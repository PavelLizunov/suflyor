// Compile the real bridge against a deterministic, in-memory CoreAudio fixture.
// No tap is opened. Detect unbalanced registration even if the device disappears
// between adding the format listener and resolving its UID for the last time.
#import <CoreAudio/AudioHardware.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <Foundation/Foundation.h>
#include <assert.h>
#include <stdio.h>

enum Scenario { Ready, Disconnected, Reassigned, RefuseFormat, RefuseDevice, RefuseIOProc, ShortPlane };
static enum Scenario scenario;
static unsigned queries, taps, aggregates, procs, starts, stops, added, removed;
static void *format_context, *default_context;
static AudioDeviceIOBlock callback;

static OSStatus read_property(const AudioObjectPropertyAddress *addr, void *data) {
  switch (addr->mSelector) {
  case kAudioHardwarePropertyTranslateUIDToDevice:
    ++queries;
    *(AudioDeviceID *)data = (queries == 2 && scenario == Disconnected) ? kAudioObjectUnknown
                             : (queries == 2 && scenario == Reassigned) ? 43
                                                                        : 42;
    return noErr;
  case kAudioDevicePropertyDeviceIsAlive:
    *(UInt32 *)data = 1;
    return noErr;
  case kAudioTapPropertyUID:
    *(CFStringRef *)data = CFStringCreateCopy(NULL, CFSTR("fixture-tap"));
    return noErr;
  case kAudioTapPropertyFormat:
    *(AudioStreamBasicDescription *)data =
        (AudioStreamBasicDescription){.mSampleRate = 48000,
                                      .mFormatID = kAudioFormatLinearPCM,
                                      .mFormatFlags = kLinearPCMFormatFlagIsFloat |
                                          (scenario == ShortPlane ? kLinearPCMFormatFlagIsNonInterleaved : 0),
                                      .mBytesPerFrame = scenario == ShortPlane ? 4 : 8,
                                      .mChannelsPerFrame = 2,
                                      .mBitsPerChannel = 32};
    return noErr;
  default:
    return kAudioHardwareUnknownPropertyError;
  }
}

static OSStatus listener(bool add, const AudioObjectPropertyAddress *addr, void *ctx) {
  const bool format = addr->mSelector == kAudioTapPropertyFormat;
  assert(format || addr->mSelector == kAudioHardwarePropertyDefaultOutputDevice);
  void **slot = format ? &format_context : &default_context;
  if (add) {
    if (format && scenario == RefuseFormat)
      return kAudioHardwareUnspecifiedError;
    assert(ctx && !*slot);
    *slot = ctx;
    ++added;
  } else {
    assert(*slot == ctx && ctx);
    *slot = NULL;
    ++removed;
  }
  return noErr;
}

static OSStatus attach(AudioDeviceIOProcID *proc, AudioDeviceIOBlock block) {
  if (scenario == RefuseIOProc)
    return kAudioHardwareUnspecifiedError;
  callback = block;
  *proc = (AudioDeviceIOProcID)(uintptr_t)1;
  ++procs;
  return noErr;
}

#define AudioObjectGetPropertyData(d, a, q, p, n, out) read_property((a), (out))
#define AudioObjectGetPropertyDataSize(d, a, q, p, n) (*(n) = sizeof(AudioStreamID), noErr)
#define AudioHardwareCreateProcessTap(description, id) (++taps, *(id) = 12, noErr)
#define AudioHardwareDestroyProcessTap(id) (assert(taps == 1 && !aggregates), --taps, noErr)
#define AudioHardwareCreateAggregateDevice(description, id) (++aggregates, *(id) = 13, noErr)
#define AudioHardwareDestroyAggregateDevice(id)                                                \
  (assert(aggregates == 1 && !procs), --aggregates, noErr)
#define AudioDeviceCreateIOProcIDWithBlock(p, dev, q, ...) attach(p, __VA_ARGS__)
#define AudioDeviceStart(dev, p)                                                               \
  (++starts, scenario == RefuseDevice ? kAudioHardwareUnspecifiedError : noErr)
#define AudioDeviceStop(dev, p) (++stops, noErr)
#define AudioDeviceDestroyIOProcID(dev, p) (assert(procs == 1), callback = nil, --procs, noErr)
#define AudioObjectAddPropertyListener(d, a, f, ctx) listener(true, a, ctx)
#define AudioObjectRemovePropertyListener(d, a, f, ctx) listener(false, a, ctx)
#include "system_capture.m"

static int exercise(enum Scenario test, const char *uid, int expected, unsigned registrations) {
  scenario = test;
  queries = starts = stops = added = removed = 0;
  int32_t error;
  double rate;
  SystemCaptureController *controller = system_capture_start(3200, uid, &rate, &error);
  assert(error == expected && (controller != NULL) == (expected == SYS_START_OK));
  if (controller) {
    assert(rate == 48000 && callback);
    float input[] = {0.25f, 0.75f, -1.0f, 0.5f};
    AudioBufferList frames = {.mNumberBuffers = 1, .mBuffers = {{2, sizeof(input), input}}};
    AudioTimeStamp time = {0};
    if (test == ShortPlane) {
      float left[] = {0.25f, -0.5f};
      // The last sentinel is outside the advertised byte count.
      float right[] = {0.75f, 1.0f};
      struct {
        UInt32 mNumberBuffers;
        AudioBuffer mBuffers[2];
      } planes = {2, {{1, sizeof(left), left}, {1, sizeof(float), right}}};
      callback(&time, (const AudioBufferList *)&planes, &time, &frames, &time);
    } else {
      callback(&time, &frames, &time, &frames, &time);
    }
    float samples[2];
    assert(system_capture_read(controller, samples, 2) == 2);
    assert(samples[0] == 0.5f && samples[1] == -0.25f);
    assert(system_capture_read(controller, samples, 2) == 0);
    system_capture_stop(controller);
  }
  assert(starts == stops && !taps && !aggregates && !procs && !callback);
  assert(added == registrations);
  if (removed != added || format_context || default_context) {
    fprintf(stderr, "scenario=%d added=%u removed=%u\n", test, added, removed);
    return 1;
  }
  return 0;
}

int main(void) {
  @autoreleasepool {
    float ring[] = {1, 2, 3, 4}, readback[4];
    _Atomic uint64_t head = 7, tail = 3;
    assert(capture_ring_read(ring, 4, &head, &tail, readback, 3) == 3);
    assert(readback[0] == 4 && readback[1] == 1 && readback[2] == 2);
    assert(capture_ring_read(ring, 4, &head, &tail, readback, 4) == 1);
    assert(readback[0] == 3 && atomic_load(&tail) == 7);
    if (exercise(ShortPlane, NULL, SYS_START_OK, 2) ||
        exercise(Ready, NULL, SYS_START_OK, 2) || exercise(Ready, "fixture", SYS_START_OK, 1) ||
        exercise(RefuseIOProc, NULL, SYS_START_IO_PROC, 0) ||
        exercise(RefuseDevice, NULL, SYS_START_DEVICE, 0) ||
        exercise(RefuseFormat, NULL, SYS_START_DEVICE, 1) ||
        exercise(Disconnected, "fixture", SYS_START_OUTPUT_UNAVAILABLE, 1) ||
        exercise(Reassigned, "fixture", SYS_START_OUTPUT_UNAVAILABLE, 1))
      return 1;
    puts("Eight CoreAudio lifecycle cases passed");
  }
  return 0;
}

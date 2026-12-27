#pragma once

#include <stdatomic.h>
#include <stdint.h>

// Single consumer, power-of-two capacity. Acquire the frames published by
// the realtime producer before reading them, then release the consumed slots.
static inline uint32_t capture_ring_read(const float *ring, uint32_t capacity,
                                         _Atomic uint64_t *head,
                                         _Atomic uint64_t *tail, float *dst,
                                         uint32_t max_frames) {
  uint64_t start = atomic_load_explicit(tail, memory_order_relaxed);
  uint64_t available = atomic_load_explicit(head, memory_order_acquire) - start;
  uint32_t n = available < max_frames ? (uint32_t)available : max_frames;
  uint32_t mask = capacity - 1;
  for (uint32_t i = 0; i < n; i++) {
    dst[i] = ring[(start + i) & mask];
  }
  atomic_store_explicit(tail, start + n, memory_order_release);
  return n;
}

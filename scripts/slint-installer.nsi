; NSIS installer for the suflyor overlay-host binary (Slint UI).
;
; Installs into %LOCALAPPDATA%\suflyor-slint\ (per-user, no admin).
; Creates a Start menu shortcut + Add/Remove Programs entry.
; Uninstaller in the install dir.
;
; Build:
;   makensis scripts/slint-installer.nsi
; Output:
;   slint-experiment/target/release/bundle/suflyor-slint-setup.exe

!define PRODUCT_NAME "suflyor"
!define PRODUCT_VERSION "0.43.0-rc.1"
!define PRODUCT_PUBLISHER "x3d_mutant"
!define PRODUCT_EXE "overlay-host.exe"
!define PRODUCT_INSTALL_DIR "$LOCALAPPDATA\suflyor-slint"
!define PRODUCT_UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\suflyor-slint"

; Use the numeric SemVer core in the fixed resource and keep RC suffixes in the strings.
!searchparse "${PRODUCT_VERSION}-0" "" PRODUCT_VERSION_CORE "-" PRODUCT_VERSION_SUFFIX
VIProductVersion "${PRODUCT_VERSION_CORE}.0"
VIAddVersionKey "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "FileVersion" "${PRODUCT_VERSION}"

SetCompressor /SOLID lzma
Unicode true
RequestExecutionLevel user
Name "${PRODUCT_NAME} ${PRODUCT_VERSION}"
OutFile "..\slint-experiment\target\release\bundle\suflyor-slint-setup.exe"
InstallDir "${PRODUCT_INSTALL_DIR}"
InstallDirRegKey HKCU "${PRODUCT_UNINST_KEY}" "InstallLocation"
ShowInstDetails show
ShowUnInstDetails show

!include "nsDialogs.nsh"
!include "LogicLib.nsh"
LoadLanguageFile "${NSISDIR}\Contrib\Language files\English.nlf"
LoadLanguageFile "${NSISDIR}\Contrib\Language files\Russian.nlf"
LangString VoiceTitle ${LANG_ENGLISH} "Local read-aloud voice"
LangString VoiceTitle ${LANG_RUSSIAN} "Локальная озвучка"
LangString VoiceInfo ${LANG_ENGLISH} "Choose a voice to download on first launch. Text stays on your computer. You can change the voice in Settings > TTS."
LangString VoiceInfo ${LANG_RUSSIAN} "Выберите голос для загрузки при первом запуске. Текст останется на компьютере. Позже голос можно сменить в настройках TTS."
LangString ChooseLater ${LANG_ENGLISH} "Choose later"
LangString ChooseLater ${LANG_RUSSIAN} "Выбрать позже"
LangString PiperVoice ${LANG_ENGLISH} "Piper — Irina and Ruslan (about 130 MB)"
LangString PiperVoice ${LANG_RUSSIAN} "Piper — Ирина и Руслан (около 130 МБ)"
LangString TeraVoice ${LANG_ENGLISH} "TeraTTS — Russian and English (about 370 MB)"
LangString TeraVoice ${LANG_RUSSIAN} "TeraTTS — русский и английский (около 370 МБ)"
LangString ZonosVoice ${LANG_ENGLISH} "ZONOS3-Mini — nini-work, Russian (about 1.15 GB)"
LangString ZonosVoice ${LANG_RUSSIAN} "ZONOS3-Mini — nini-work, русский (около 1,15 ГБ)"
LangString VoiceError ${LANG_ENGLISH} "Setup could not save the selected voice. Choose it in Settings > TTS on first launch."
LangString VoiceError ${LANG_RUSSIAN} "Не удалось сохранить выбор голоса. При первом запуске выберите его в настройках TTS."
Var VoiceChoice
Var VoicePiper
Var VoiceTera
Var VoiceZonos

Page directory
Page custom ChooseVoice SaveVoice
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Function ChooseVoice
  ; An upgrade must never replace a user's saved voice.
  ${If} ${FileExists} "$INSTDIR\${PRODUCT_EXE}"
  ${OrIf} ${FileExists} "$APPDATA\suflyor\config.json"
  ${OrIf} ${FileExists} "$APPDATA\suflyor\setup-wizard.complete"
    StrCpy $VoiceChoice ""
    Abort
  ${EndIf}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 12u "$(VoiceTitle)"
  Pop $0
  ${NSD_CreateLabel} 0 18u 100% 30u "$(VoiceInfo)"
  Pop $0
  ${NSD_CreateRadioButton} 0 50u 100% 15u "$(ChooseLater)"
  Pop $0
  ${NSD_CreateRadioButton} 0 71u 100% 15u "$(PiperVoice)"
  Pop $VoicePiper
  ${NSD_CreateRadioButton} 0 92u 100% 15u "$(TeraVoice)"
  Pop $VoiceTera
  ${NSD_CreateRadioButton} 0 113u 100% 15u "$(ZonosVoice)"
  Pop $VoiceZonos
  ${NSD_Check} $0
  nsDialogs::Show
FunctionEnd

Function SaveVoice
  StrCpy $VoiceChoice ""
  ${NSD_GetState} $VoicePiper $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $VoiceChoice "piper"
  ${EndIf}
  ${NSD_GetState} $VoiceTera $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $VoiceChoice "tera"
  ${EndIf}
  ${NSD_GetState} $VoiceZonos $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $VoiceChoice "zonos"
  ${EndIf}
FunctionEnd

!macro CheckInstalledCopy
  ; Only a successful check allows replacing or deleting files. The helper
  ; limits any confirmed stop to processes under this installation directory.
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=stop-installed-suflyor.ps1 "stop-installed-suflyor.ps1"
  ; A 32-bit PowerShell cannot resolve the path of a 64-bit host.
  StrCpy $2 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" 0 +2
    StrCpy $2 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  check_processes:
    nsExec::ExecToStack '"$2" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\stop-installed-suflyor.ps1" -InstallDir "$INSTDIR" -CheckOnly'
    Pop $0
    Pop $1
    StrCmp $0 0 processes_clear
    StrCmp $0 10 processes_running
    MessageBox MB_RETRYCANCEL|MB_ICONSTOP "Could not check whether Suflyor is running. Check that Windows PowerShell is available, then retry." /SD IDCANCEL IDRETRY check_processes IDCANCEL processes_cancelled
  processes_running:
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "Suflyor is running. Close this installed copy to continue? The current session and speech will stop. Other copies will stay open." /SD IDCANCEL IDCANCEL processes_cancelled
    nsExec::ExecToStack '"$2" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\stop-installed-suflyor.ps1" -InstallDir "$INSTDIR"'
    Pop $0
    Pop $1
    StrCmp $0 0 processes_clear
    MessageBox MB_RETRYCANCEL|MB_ICONSTOP "Could not close Suflyor. Close the installed copy manually, then retry." /SD IDCANCEL IDRETRY check_processes
  processes_cancelled:
    SetErrorLevel 1
    Abort
  processes_clear:
!macroend

Section "Main" SEC_MAIN
  !insertmacro CheckInstalledCopy
  SetOutPath "$INSTDIR"
  File "..\slint-experiment\target\release\${PRODUCT_EXE}"
  ; Read-aloud (TTS) sidecar — a separate process so its neural-TTS onnxruntime
  ; never shares a binary with the app's ort/GigaAM STT (two static onnxruntimes
  ; crash). overlay-host spawns it from beside itself. The voices themselves are
  ; NOT bundled (too large) — installed on demand from Settings -> "Озвучка".
  File "..\slint-experiment\target\release\suflyor-tts.exe"
  ; RC17 — experimental TeraTTSv2 read-aloud sidecar (ort ONNX graphs). Its
  ; ~370 MB model is NEVER bundled here — downloaded on demand from the pinned
  ; upstream revision via Settings -> Read aloud -> Tera -> Install model.
  ; See suflyor-teratts/NOTICE.md: upstream ships no LICENSE, so redistribution
  ; of the weights is gated until an archived author grant is on file.
  File "..\slint-experiment\target\release\suflyor-teratts.exe"
  ; onnxruntime (GigaAM STT) is STATICALLY linked into the exe (ort 2.0
  ; download-binaries, no load-dynamic) -> no onnxruntime.dll to ship.
  ; The statically linked DirectML provider imports DMLCreateDevice1 at process
  ; startup. Older Windows 10 builds ship a system DirectML.dll without that
  ; export, so bundle the exact redistributable selected by ort at build time.
  File "..\slint-experiment\target\release\DirectML.dll"
  ; Nemotron V3 diarization runtime (~102 MB CUDA zip) and GGUF weights are
  ; downloaded on demand inside the app (Settings / Transcript -> Diarization)
  ; instead of inflating every Windows installer download. Legacy $INSTDIR\nemotron
  ; folders from 0.39.0-0.41.0-rc.3 are still cleaned on uninstall below.
  ; App icon — used by the Start-menu + Desktop shortcuts and the
  ; Add/Remove Programs entry (the .exe also embeds it via build.rs).
  File "..\slint-experiment\assets\icon.ico"
  ; Translations are compiled into the host. Keep the working directory
  ; of existing shortcuts and remove legacy .po files on uninstall.
  SetOutPath "$INSTDIR\translations\ru\LC_MESSAGES"

  ; Start menu shortcut
  CreateDirectory "$SMPROGRAMS\suflyor-slint"
  CreateShortcut "$SMPROGRAMS\suflyor-slint\suflyor (Slint).lnk" "$INSTDIR\${PRODUCT_EXE}" "" "$INSTDIR\icon.ico" 0

  ; Desktop shortcut
  CreateShortcut "$DESKTOP\suflyor (Slint).lnk" "$INSTDIR\${PRODUCT_EXE}" "" "$INSTDIR\icon.ico" 0

  ; Store only the requested engine. The app uses its normal verified downloader.
  Delete "$INSTDIR\setup-voice.txt"
  ${If} $VoiceChoice != ""
    ClearErrors
    FileOpen $0 "$INSTDIR\setup-voice.txt" w
    IfErrors voice_error
    FileWrite $0 "$VoiceChoice"
    FileClose $0
    IfErrors voice_error
    Goto voice_done
    voice_error:
      Delete "$INSTDIR\setup-voice.txt"
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(VoiceError)"
    voice_done:
  ${EndIf}

  ; Uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Add/Remove Programs entry
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "DisplayIcon" "$\"$INSTDIR\icon.ico$\""
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "NoModify" "1"
  WriteRegStr HKCU "${PRODUCT_UNINST_KEY}" "NoRepair" "1"
SectionEnd

Section "Uninstall"
  !insertmacro CheckInstalledCopy
  ; A process can still start after the check. Keep the uninstall entry
  ; and shortcuts until all shipped binaries have been removed.
  remove_binaries:
    ClearErrors
    Delete "$INSTDIR\${PRODUCT_EXE}"
    Delete "$INSTDIR\suflyor-tts.exe"
    Delete "$INSTDIR\suflyor-teratts.exe"
    Delete "$INSTDIR\DirectML.dll"
    IfErrors 0 binaries_removed
    MessageBox MB_RETRYCANCEL|MB_ICONSTOP "Could not remove all Suflyor binaries. Close any running copy, then retry." /SD IDCANCEL IDRETRY remove_binaries
    SetErrorLevel 1
    Abort
  binaries_removed:
  Delete "$INSTDIR\setup-voice.txt"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$INSTDIR\translations\ru\LC_MESSAGES\slint-replay.po"
  RMDir "$INSTDIR\translations\ru\LC_MESSAGES"
  RMDir "$INSTDIR\translations\ru"
  RMDir "$INSTDIR\translations"
  RMDir /r "$INSTDIR\nemotron"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\suflyor-slint\suflyor (Slint).lnk"
  RMDir "$SMPROGRAMS\suflyor-slint"
  Delete "$DESKTOP\suflyor (Slint).lnk"

  ; fs-audit — offer to remove user data + downloaded AI models. Opt-in so a
  ; reinstall/upgrade keeps the user's sessions by default. $APPDATA / $PROFILE
  ; are per-user (RequestExecutionLevel user), so no elevation is needed. Covers
  ; the brand data dir AND the legacy "overlay-mvp" name (in case the build was
  ; uninstalled before ever launching the renamed version), plus the model tree.
  ; "No" is the default button and the silent answer (/SD): a silent uninstall
  ; keeps the data and never waits on this box.
  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "Удалить также ваши данные (настройки, история сессий, записи) и скачанные модели ИИ?$\n$\nДа — стереть всё с диска. Нет — оставить данные (на случай переустановки)." /SD IDNO IDNO uninst_keep_data
    RMDir /r "$APPDATA\suflyor"
    RMDir /r "$APPDATA\overlay-mvp"
    RMDir /r "$PROFILE\suflyor-local-ai"
  uninst_keep_data:

  DeleteRegKey HKCU "${PRODUCT_UNINST_KEY}"
SectionEnd

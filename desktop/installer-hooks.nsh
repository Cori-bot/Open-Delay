; Open-Delay keeps its settings next to the program, in
; $LOCALAPPDATA\Open-Delay (see open_delay_service::default_data_dir), which the
; stock "Delete the application data" option does not cover. When the user ticks
; that option (and only outside an update), also remove what the engine wrote
; there, so a reinstall starts fresh: welcome tour, assistant and default
; settings. Program files are removed by the regular uninstaller.
;
; Only the engine's own files are deleted, never the folder's other contents:
;   config.json, config.json.bad-<ms>-<uuid> (quarantine, crates/core/src/config.rs),
;   config.tmp-<pid>-<uuid> (atomic save), overlay.json, overlay.json.bad-<uuid>,
;   overlay.tmp-<uuid> (crates/service/src/overlay.rs), instance.lock, runtime.json
;   and history-<uuid>.ring (NSIS wildcards cannot target a UUID: history-*.ring).
; A folder that is a junction or symbolic link (reparse point) is left alone, and
; RMDir without /r only removes it once it is empty.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    StrCpy $0 "$LOCALAPPDATA\Open-Delay"
    ${If} ${FileExists} "$0\*.*"
      ; FILE_ATTRIBUTE_REPARSE_POINT = 0x400; INVALID_FILE_ATTRIBUTES = -1.
      System::Call 'kernel32::GetFileAttributesW(w r0) i .r1'
      IntOp $2 $1 & 0x400
      ${If} $1 <> -1
      ${AndIf} $2 = 0
        Delete "$0\config.json"
        Delete "$0\config.json.bad-*"
        Delete "$0\config.tmp-*"
        Delete "$0\overlay.json"
        Delete "$0\overlay.json.bad-*"
        Delete "$0\overlay.tmp-*"
        Delete "$0\instance.lock"
        Delete "$0\runtime.json"
        Delete "$0\history-*.ring"
        RMDir "$0"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

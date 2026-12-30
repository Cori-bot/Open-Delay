; Open-Delay keeps its settings next to the program, in
; $LOCALAPPDATA\Open-Delay (see open_delay_service::default_data_dir), which the
; stock "Delete the application data" option does not cover. Outside an update
; (/UPDATE), the per-user Windows autostart entry
; (HKCU\Software\Microsoft\Windows\CurrentVersion\Run "Open-Delay") is always
; removed. When the user also ticks "Delete the application data" outside an
; update, remove what the engine wrote there, so a reinstall starts fresh:
; welcome tour, assistant and default settings. Program files are removed by
; the regular uninstaller.
;
; Only the engine's own files are deleted, never the folder's other contents:
;   config.json, config.json.bad-<ms>-<uuid> (quarantine, crates/core/src/config.rs),
;   config.tmp-<pid>-<uuid> (atomic save), overlay.json, overlay.json.bad-<uuid>,
;   overlay.tmp-<uuid> (crates/service/src/overlay.rs), instance.lock, runtime.json,
;   history-<uuid>.ring (NSIS wildcards cannot target a UUID: history-*.ring),
;   last-stream.json, last-stream.tmp-* and logs\open-delay.log*.
; Any folder that is a junction or symbolic link (reparse point) is left alone,
; including $LOCALAPPDATA\Open-Delay\logs, and RMDir without /r only removes a
; folder once it is empty.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Open-Delay"
    ${If} $DeleteAppDataCheckboxState = 1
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
          Delete "$0\last-stream.json"
          Delete "$0\last-stream.tmp-*"
          StrCpy $3 "$0\logs"
          ${If} ${FileExists} "$3\*.*"
            System::Call 'kernel32::GetFileAttributesW(w r3) i .r1'
            IntOp $2 $1 & 0x400
            ${If} $1 <> -1
            ${AndIf} $2 = 0
              Delete "$3\open-delay.log"
              Delete "$3\open-delay.log.*"
              RMDir "$3"
            ${EndIf}
          ${EndIf}
          RMDir "$0"
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

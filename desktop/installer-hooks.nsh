; Open-Delay keeps its settings next to the program, in
; $LOCALAPPDATA\Open-Delay (see open_delay_service::default_data_dir), which the
; stock "Delete the application data" option does not cover. When the user ticks
; that option (and only outside an update), also remove what the engine wrote
; there, so a reinstall starts fresh: welcome tour, assistant and default
; settings. Program files are removed by the regular uninstaller.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    Delete "$LOCALAPPDATA\Open-Delay\config.json"
    Delete "$LOCALAPPDATA\Open-Delay\overlay.json"
    Delete "$LOCALAPPDATA\Open-Delay\instance.lock"
    Delete "$LOCALAPPDATA\Open-Delay\runtime.json"
    Delete "$LOCALAPPDATA\Open-Delay\history-*.ring"
    RMDir "$LOCALAPPDATA\Open-Delay"
  ${EndIf}
!macroend

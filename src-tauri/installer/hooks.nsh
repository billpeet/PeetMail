; Tells Windows that PeetMail can open email links (mailto:), so it's listed under
; Settings > Apps > Default apps. Whether it does is the user's choice (default_mail.rs).
; Runs on updates too, so copies installed before this get it.

!define PEET_MAILTO "Software\Classes\PeetMail.Url.mailto"
!define PEET_CLIENT "Software\Clients\Mail\PeetMail"

!macro PEET_ASSOCIATIONS_CHANGED
  ; SHCNE_ASSOCCHANGED
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

; The program that talks to Signal ends when PeetMail does, but not always before its file is
; replaced. It can be stopped at any time: what PeetMail hasn't stored Signal still has. And an
; agent can be running peetmail-cli, which only asks PeetMail things.
; PeetMail itself has to be closed first, or it starts it again. Tauri's template does that
; right after this, too late.
!macro PEET_STOP_PROGRAMS
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  nsis_tauri_utils::KillProcessCurrentUser "peetmail-cli.exe"
  Pop $R0
  nsis_tauri_utils::KillProcessCurrentUser "peetmail-signal.exe"
  Pop $R0
  ${If} $R0 = 0
    Sleep 500
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro PEET_STOP_PROGRAMS
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro PEET_STOP_PROGRAMS
  ; What turning agent access on made (agent/program.rs), and nothing else that's in there. It
  ; takes its folder out of PATH itself.
  ${If} $UpdateMode <> 1
    nsExec::Exec '"$INSTDIR\peetmail-cli.exe" --uninstall'
    Pop $R0
    Delete "$INSTDIR\peetmail-cli\peetmail-cli.exe"
    Delete "$INSTDIR\peetmail-cli\.peetmail-cli-*.new"
    Delete "$INSTDIR\peetmail-cli\.peetmail-cli-*.old"
    RMDir "$INSTDIR\peetmail-cli"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "${PEET_MAILTO}" "" "PeetMail email link"
  WriteRegStr HKCU "${PEET_MAILTO}" "URL Protocol" ""
  WriteRegStr HKCU "${PEET_MAILTO}\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr HKCU "${PEET_MAILTO}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  WriteRegStr HKCU "${PEET_CLIENT}" "" "PeetMail"
  WriteRegStr HKCU "${PEET_CLIENT}\Capabilities" "ApplicationName" "PeetMail"
  WriteRegStr HKCU "${PEET_CLIENT}\Capabilities" "ApplicationDescription" "Keyboard-first mail and calendar"
  WriteRegStr HKCU "${PEET_CLIENT}\Capabilities" "ApplicationIcon" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr HKCU "${PEET_CLIENT}\Capabilities\URLAssociations" "mailto" "PeetMail.Url.mailto"
  WriteRegStr HKCU "Software\RegisteredApplications" "PeetMail" "${PEET_CLIENT}\Capabilities"
  !insertmacro PEET_ASSOCIATIONS_CHANGED
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\RegisteredApplications" "PeetMail"
    DeleteRegKey HKCU "${PEET_CLIENT}"
    DeleteRegKey HKCU "${PEET_MAILTO}"
    !insertmacro PEET_ASSOCIATIONS_CHANGED
  ${EndIf}
!macroend

; Tells Windows that PeetMail can open email links (mailto:), so it's listed under
; Settings > Apps > Default apps. Whether it does is the user's choice (default_mail.rs).
; Runs on updates too, so copies installed before this get it.

!define PEET_MAILTO "Software\Classes\PeetMail.Url.mailto"
!define PEET_CLIENT "Software\Clients\Mail\PeetMail"

!macro PEET_ASSOCIATIONS_CHANGED
  ; SHCNE_ASSOCCHANGED
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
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

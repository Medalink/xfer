!macro NSIS_HOOK_PREINSTALL
  IfFileExists "$INSTDIR\xfer.exe" 0 +3
  nsExec::Exec '"$INSTDIR\xfer.exe" stop'
  Pop $0
  Delete "$INSTDIR\xfer_shell.dll.old"
  IfFileExists "$INSTDIR\xfer_shell.dll" 0 +2
  Rename "$INSTDIR\xfer_shell.dll" "$INSTDIR\xfer_shell.dll.old"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec '"$INSTDIR\xfer.exe" integrate install'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec '"$INSTDIR\xfer.exe" stop'
  Pop $0
  nsExec::Exec '"$INSTDIR\xfer.exe" integrate uninstall'
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\xfer_shell.dll.old"
!macroend

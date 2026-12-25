!macro explorerShortcut link
  CreateShortCut "${link}" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "--explorer" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" 1
  WinShell::SetLnkAUMI "${link}" "com.searchmate.explorer"
!macroend

!macro customInit
  ; The first test versions had the file explorer in a program of its own.
  nsExec::Exec 'taskkill /im SearchMateExplorer.exe'
  Pop $0
  ${If} $0 == 0
    Sleep 2000
  ${EndIf}
!macroend

!macro customInstall
  !insertmacro explorerShortcut "$SMPROGRAMS\SearchMate Explorer.lnk"
  StrCpy $0 "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\SearchMate Explorer.lnk"
  ${If} ${FileExists} "$0"
    !insertmacro explorerShortcut "$0"
  ${EndIf}
!macroend

!macro customUnInstall
  ${ifNot} ${isUpdated}
    ExecWait '"$INSTDIR\${APP_EXECUTABLE_FILENAME}" --undo-windows-settings'
    Delete "$SMPROGRAMS\SearchMate Explorer.lnk"
  ${endIf}
!macroend

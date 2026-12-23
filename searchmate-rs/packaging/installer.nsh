!macro closeExplorer
  nsExec::Exec 'taskkill /im SearchMateExplorer.exe'
  Pop $0
  ${If} $0 == 0
    Sleep 2000
  ${EndIf}
!macroend

!macro customInit
  !insertmacro closeExplorer
!macroend

!macro customUnInit
  !insertmacro closeExplorer
!macroend

!macro customInstall
  CreateShortCut "$SMPROGRAMS\SearchMate Explorer.lnk" "$INSTDIR\SearchMateExplorer.exe"
!macroend

!macro customUnInstall
  ${ifNot} ${isUpdated}
    ExecWait '"$INSTDIR\SearchMate.exe" --undo-windows-settings'
    Delete "$SMPROGRAMS\SearchMate Explorer.lnk"
  ${endIf}
!macroend

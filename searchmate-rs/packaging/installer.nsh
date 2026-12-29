!macro explorerShortcut link
  CreateShortCut "${link}" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "--explorer" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" 1
  WinShell::SetLnkAUMI "${link}" "com.searchmate.explorer"
!macroend

; Removers of older versions delete the whole folder, also files of the user that are in it. This one takes their place.
!macro replaceOldRemover root
  ReadRegStr $R2 ${root} "${INSTALL_REGISTRY_KEY}" InstallLocation
  ${If} $R2 != ""
  ${AndIf} ${FileExists} "$R2\${UNINSTALL_FILENAME}"
    File "/oname=$R2\${UNINSTALL_FILENAME}" "${UNINSTALLER_OUT_FILE}"
  ${EndIf}
!macroend

!macro customInit
  !ifndef BUILD_UNINSTALLER
    ; An install for all users goes on in a second program with more rights, and that one skips customCheckAppRunning.
    ${If} ${UAC_IsInnerInstance}
      !insertmacro replaceOldRemover HKLM
      !insertmacro replaceOldRemover HKCU
    ${EndIf}
  !endif
  ; The first test versions had the file explorer in a program of its own.
  nsExec::Exec 'taskkill /im SearchMateExplorer.exe'
  Pop $0
  ${If} $0 == 0
    Sleep 2000
  ${EndIf}
  nsExec::Exec 'taskkill /im SearchMateTasks.exe'
  Pop $0
  nsExec::Exec 'taskkill /im SearchMateSnap.exe'
  Pop $0
!macroend

!macro customInstall
  !insertmacro explorerShortcut "$SMPROGRAMS\SearchMate Explorer.lnk"
  CreateShortCut "$SMPROGRAMS\SearchMate Screenshot.lnk" "$INSTDIR\SearchMateSnap.exe" "" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" 0
  ; Windows remembers the name that older versions had, which was the name of the file.
  DeleteRegValue HKCU "Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache" "$INSTDIR\${APP_EXECUTABLE_FILENAME}.FriendlyAppName"
  CreateShortCut "$SMPROGRAMS\SearchMate Tasks.lnk" "$INSTDIR\SearchMateTasks.exe"
  StrCpy $0 "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\SearchMate Explorer.lnk"
  ${If} ${FileExists} "$0"
    !insertmacro explorerShortcut "$0"
  ${EndIf}
!macroend

!macro customRemoveFiles
  SetOutPath $TEMP
  StrCpy $R1 0
  ${Do}
    ClearErrors
    Delete "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
    ${IfNot} ${Errors}
      ${ExitDo}
    ${EndIf}
    IntOp $R1 $R1 + 1
    ${If} $R1 > 10
      Abort "SearchMate is still open, so nothing was removed."
    ${EndIf}
    Sleep 500
  ${Loop}
  nsExec::Exec 'taskkill /f /im SearchMateTasks.exe'
  Pop $0
  Delete "$INSTDIR\SearchMateSnap.exe"
  Delete "$INSTDIR\SearchMateTasks.exe"
  ${If} ${FileExists} "$INSTDIR\SearchMate License.txt"
    Delete "$INSTDIR\SearchMate License.txt"
  ${Else}
    ; The name in version 1.5.0. Later on, a file with this name belongs to the user.
    Delete "$INSTDIR\LICENSE.txt"
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\resources\app.asar"
    ; Version 1.4 and older.
    RMDir /r "$INSTDIR\resources"
    RMDir /r "$INSTDIR\locales"
    Delete "$INSTDIR\chrome_100_percent.pak"
    Delete "$INSTDIR\chrome_200_percent.pak"
    Delete "$INSTDIR\resources.pak"
    Delete "$INSTDIR\LICENSE.electron.txt"
    Delete "$INSTDIR\LICENSES.chromium.html"
    Delete "$INSTDIR\d3dcompiler_47.dll"
    Delete "$INSTDIR\ffmpeg.dll"
    Delete "$INSTDIR\icudtl.dat"
    Delete "$INSTDIR\libEGL.dll"
    Delete "$INSTDIR\libGLESv2.dll"
    Delete "$INSTDIR\snapshot_blob.bin"
    Delete "$INSTDIR\v8_context_snapshot.bin"
    Delete "$INSTDIR\vk_swiftshader.dll"
    Delete "$INSTDIR\vk_swiftshader_icd.json"
    Delete "$INSTDIR\vulkan-1.dll"
  ${EndIf}
  Delete "$INSTDIR\${UNINSTALL_FILENAME}"
  RMDir "$INSTDIR"
!macroend

!include "getProcessInfo.nsh"
Var pid

; SearchMate has this event while it copies or moves files. Closing it then would leave half a file behind.
!macro waitForFileWork
  StrCpy $R1 0
  ${Do}
    System::Call 'kernel32::OpenEvent(i 0x100000, i 0, t "Local\SearchMate.Working") p.R2'
    ${If} $R2 P= 0
      ${ExitDo}
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p R2)'
    IntOp $R1 $R1 + 1
    ${If} ${Silent}
      ${If} $R1 > 3600
        SetErrorLevel 2
        Quit
      ${EndIf}
      Sleep 500
    ${Else}
      MessageBox MB_RETRYCANCEL|MB_ICONINFORMATION "SearchMate is still working on files. Try again when it is done." IDRETRY +2
      Quit
    ${EndIf}
  ${Loop}
!macroend

; Runs just before the old version is removed.
!macro customCheckAppRunning
  ; With PowerShell it would close every program in the folder. Without, it goes by the name of ours.
  Var /GLOBAL IsPowerShellAvailable
  StrCpy $IsPowerShellAvailable 1
  !insertmacro waitForFileWork
  !insertmacro _CHECK_APP_RUNNING
  !ifndef BUILD_UNINSTALLER
    !insertmacro replaceOldRemover SHELL_CONTEXT
  !endif
!macroend

!macro customUnInstall
  ${ifNot} ${isUpdated}
    ExecWait '"$INSTDIR\${APP_EXECUTABLE_FILENAME}" --undo-windows-settings'
    Delete "$SMPROGRAMS\SearchMate Explorer.lnk"
    Delete "$SMPROGRAMS\SearchMate Screenshot.lnk"
    Delete "$SMPROGRAMS\SearchMate Tasks.lnk"
  ${endIf}
!macroend

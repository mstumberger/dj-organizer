; Tauri's template closes the window program itself. These two may be moving files or writing a
; stick, so they are never ended: the installer stops before it has changed anything.
; STOP is what happens before the installer ends.
!macro StopIfOpen NAME STOP
  ${If} ${FileExists} "$INSTDIR\${NAME}"
    ClearErrors
    FileOpen $0 "$INSTDIR\${NAME}" a
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "${NAME} is still running. Let it finish, then try again." /SD IDOK
      !insertmacro ${STOP}
      SetErrorLevel 2
      Quit
    ${EndIf}
    FileClose $0
  ${EndIf}
!macroend

!macro Nothing
!macroend

; An update from inside the program (/S /UPDATE /R) has already closed the window. The old version
; comes back and says that the new one was not installed.
!macro OpenOldVersion
  ${If} ${Silent}
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/R" $1
    ${IfNot} ${Errors}
      nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
      Pop $1
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro StopIfOpen "dj-organizer.exe" OpenOldVersion
  !insertmacro StopIfOpen "dj-organizer-cdj.exe" OpenOldVersion
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro StopIfOpen "dj-organizer.exe" Nothing
  !insertmacro StopIfOpen "dj-organizer-cdj.exe" Nothing
!macroend

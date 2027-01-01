; Updating: when Clippy Studio is already installed, ask once, then replace it in place.
; Clips, settings, shortcuts and "Open Clippy Studio when Windows starts" all stay.
!define MUI_CUSTOMFUNCTION_GUIINIT ReplaceInstalled

; This hook sits outside any section, after the installer's own variables, so a function can go here.
!macro NSIS_HOOK_PREFINISHPAGE
  Var Replacing
  Function ReplaceInstalled
    ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $ExistingVersion == ""
    ${OrIf} $PassiveMode = 1
      Return
    ${EndIf}
    MessageBox MB_OKCANCEL|MB_ICONINFORMATION "${PRODUCTNAME} $ExistingVersion is installed. Replace it with ${VERSION}?$\n$\nYour clips and settings stay. ${PRODUCTNAME} closes for a moment, so stop any recording first." IDOK +2
    Quit
    StrCpy $Replacing 1
    StrCpy $PassiveMode 1
    StrCpy $UpdateMode 1
  FunctionEnd
!macroend

; Passive installs don't show the page that starts the app.
!macro NSIS_HOOK_POSTINSTALL
  ${If} $Replacing = 1
    nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
  ${EndIf}
!macroend

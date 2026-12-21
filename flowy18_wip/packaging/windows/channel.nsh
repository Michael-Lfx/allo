Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include x64.nsh

!ifdef PREVIEW
  !define PRODUCT "Flowy Studio 1.8 Preview"
  !define ID "FlowyStudio.1.8.Preview"
  !define BASENAME "FlowyPreview"
  !define SCHEME "flowystudio-preview"
!else ifdef STABLE
  !define PRODUCT "Flowy Studio"
  !define ID "FlowyStudio"
  !define BASENAME "FlowyStudio"
  !define SCHEME "flowystudio"
!else
  !error "Must specify PREVIEW or STABLE"
!endif
!define ROOT "$LOCALAPPDATA\Programs\${ID}"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define APP "${BASENAME}.exe"
!define RUNTIME "vcruntime140.dll"
!define UNINSTALL "Uninstall.exe"
!define MENU "$SMPROGRAMS\${PRODUCT}.lnk"
!define DESKTOP "$DESKTOP\${PRODUCT}.lnk"
Name "${PRODUCT}"
ShowInstDetails show
AutoCloseWindow true

!macro RequirePlatform
  SetShellVarContext current
  SetRegView 64
  ${IfNot} ${IsNativeAMD64}
    SetErrorLevel 1633
    Quit
  ${EndIf}
!macroend

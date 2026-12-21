!include channel.nsh
OutFile "${BASENAME}-${PACKAGE_VERSION}-x64-setup.exe"
VIProductVersion "${PACKAGE_VERSION}"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "FileDescription" "${PRODUCT} Setup"
VIAddVersionKey "ProductVersion" "${PACKAGE_VERSION}"
VIAddVersionKey "FileVersion" "${PACKAGE_VERSION}"
VIAddVersionKey "LegalCopyright" "Flowy"
LoadLanguageFile "${NSISDIR}\Contrib\Language files\SimpChinese.nlf"
Page components
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
Var Updating
Var Gate
Var Created

!macro CheckReservedValues CONFLICT
  StrCpy $1 0
checkValue:
  ClearErrors
  EnumRegValue $0 HKCU "${KEY}" $1
  IfErrors valuesFree
  StrCmp $0 "Owner" ${CONFLICT}
  StrCmp $0 "InstallLocation" ${CONFLICT}
  StrCmp $0 "DisplayName" ${CONFLICT}
  StrCmp $0 "DisplayVersion" ${CONFLICT}
  StrCmp $0 "DisplayIcon" ${CONFLICT}
  StrCmp $0 "UninstallString" ${CONFLICT}
  StrCmp $0 "QuietUninstallString" ${CONFLICT}
  StrCmp $0 "NoModify" ${CONFLICT}
  StrCmp $0 "NoRepair" ${CONFLICT}
  StrCmp $0 "AppTime" ${CONFLICT}
  StrCmp $0 "UninstallTime" ${CONFLICT}
  StrCmp $0 "MenuTime" ${CONFLICT}
  StrCmp $0 "DesktopTime" ${CONFLICT}
  IntOp $1 $1 + 1
  Goto checkValue
valuesFree:
  ClearErrors
!macroend

!macro ForgetPackage
  ; Preserve any values or subkeys not created by this package.
  DeleteRegValue HKCU "${KEY}" "DesktopTime"
  ClearErrors
  DeleteRegValue HKCU "${KEY}" "MenuTime"
  DeleteRegValue HKCU "${KEY}" "AppTime"
  DeleteRegValue HKCU "${KEY}" "UninstallTime"
  DeleteRegValue HKCU "${KEY}" "NoRepair"
  DeleteRegValue HKCU "${KEY}" "NoModify"
  DeleteRegValue HKCU "${KEY}" "QuietUninstallString"
  DeleteRegValue HKCU "${KEY}" "UninstallString"
  DeleteRegValue HKCU "${KEY}" "DisplayIcon"
  DeleteRegValue HKCU "${KEY}" "DisplayVersion"
  DeleteRegValue HKCU "${KEY}" "DisplayName"
  DeleteRegValue HKCU "${KEY}" "InstallLocation"
  DeleteRegValue HKCU "${KEY}" "Owner"
  DeleteRegKey /ifempty HKCU "${KEY}"
!macroend

!macro Stop CODE TEXT
  MessageBox MB_OK|MB_ICONSTOP "${TEXT}" /SD IDOK
  SetErrorLevel ${CODE}
  Quit
!macroend

!macro Initialize
  !insertmacro RequirePlatform
  ; Never accept an install/uninstall destination from /D, _?= or the registry.
  StrCpy $INSTDIR "${ROOT}"
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\${ID}.Install") p.r0 ?e'
  Pop $1
  StrCpy $Gate $0
  ${If} $0 == 0
  ${OrIf} $1 == 183
    !insertmacro Stop 1618 "已有安装或卸载任务在运行。"
  ${EndIf}
!macroend

!macro RejectLink PATH
  System::Call 'kernel32::GetFileAttributesW(w "${PATH}") i.r0'
  ${If} $0 != -1
    IntOp $0 $0 & 0x400
    ${If} $0 != 0
      !insertmacro Stop 5 "安装路径包含重解析点，已停止操作。"
    ${EndIf}
  ${EndIf}
!macroend

!macro Remember PATH TAG
  ClearErrors
  GetFileTime "${PATH}" $0 $1
  IfErrors installError
  WriteRegStr HKCU "${KEY}" "${TAG}" "$0:$1"
  IfErrors installError
!macroend

!macro VerifyFile PATH TAG
  !insertmacro RejectLink "${PATH}"
  ClearErrors
  GetFileTime "${PATH}" $0 $1
  ReadRegStr $2 HKCU "${KEY}" "${TAG}"
  IfErrors notOwned
  StrCmp $2 "$0:$1" +2
  Goto notOwned
!macroend

!macro CheckOwner
  !insertmacro RejectLink "$LOCALAPPDATA\Programs"
  !insertmacro RejectLink "$INSTDIR"
  ReadRegStr $0 HKCU "${KEY}" "InstallLocation"
  StrCmp $0 "$INSTDIR" +2
  Goto notOwned
  ReadRegStr $0 HKCU "${KEY}" "Owner"
  StrCmp $0 "${ID}" +2
  Goto notOwned
  !insertmacro VerifyFile "$INSTDIR\${UNINSTALL}" UninstallTime
  !insertmacro VerifyFile "$INSTDIR\${APP}" AppTime
  ; A mapped image or a sharing violation must fail before any metadata changes.
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\${APP}", i 0xC0000000, i 0, p 0, i 3, i 0, p 0) p.r0'
  ${If} $0 == -1
    !insertmacro Stop 32 "请先退出程序，再重试。"
  ${EndIf}
  System::Call 'kernel32::CloseHandle(p r0)'
  ; Require KEY_SET_VALUE in the same 64-bit HKCU view before touching files.
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "${KEY}", i 0, i 0x102, *p .r1) i.r0'
  ${If} $0 != 0
    !insertmacro Stop 5 "无法更新当前用户的卸载项，请检查权限。"
  ${EndIf}
  System::Call 'advapi32::RegCloseKey(p r1)'
!macroend

Function .onInit
  !insertmacro Initialize
  ; This installer is a 32-bit process. Inspect the native x64 system directory.
  IfFileExists "$WINDIR\Sysnative\vcruntime140.dll" runtimePresent
    !insertmacro Stop 1157 "缺少 Microsoft Visual C++ x64 运行库，程序无法启动。请按组织要求从微软官方下载并安装后重试。$\r$\nhttps://aka.ms/vc14/vc_redist.x64.exe"
runtimePresent:
  IfFileExists "$WINDIR\Sysnative\icuuc.dll" icuPresent
    !insertmacro Stop 1157 "缺少 Windows x64 的 icuuc.dll。请检查系统版本和系统更新，勿单独下载 DLL。"
icuPresent:
  IfFileExists "$WINDIR\Sysnative\d3d11.dll" d3dPresent
    !insertmacro Stop 1157 "缺少 Windows Direct3D 11。请检查系统和图形驱动。"
d3dPresent:
  IfFileExists "$WINDIR\Sysnative\dxgi.dll" dxgiPresent
    !insertmacro Stop 1157 "缺少 Windows DXGI。请检查系统和图形驱动。"
dxgiPresent:
  StrCpy $Updating 0
  StrCpy $Created 0
  ReadRegStr $0 HKCU "${KEY}" "Owner"
  ${If} $0 != ""
    StrCpy $Updating 1
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro Initialize
FunctionEnd

Section "${PRODUCT}" Main
  SectionIn RO
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  ClearErrors
  File "${APP}"
  IfErrors installError
  ${If} $Updating == 1
    !insertmacro CheckOwner
    ; Stage beside the target. Never delete or schedule replacement of a busy EXE.
    System::Call 'kernel32::CopyFileW(w "$PLUGINSDIR\${APP}", w "$INSTDIR\app.pending", i 1) i.r0'
    StrCmp $0 0 installError
    System::Call 'kernel32::MoveFileExW(w "$INSTDIR\app.pending", w "$INSTDIR\${APP}", i 9) i.r0'
    ${If} $0 == 0
      Delete "$INSTDIR\app.pending"
      !insertmacro Stop 32 "不能替换程序，请退出后重试。"
    ${EndIf}
    !insertmacro Remember "$INSTDIR\${APP}" AppTime
    WriteRegStr HKCU "${KEY}" "DisplayVersion" "${PACKAGE_VERSION}"
    IfErrors installError
    Goto done
  ${EndIf}

  !insertmacro RejectLink "$LOCALAPPDATA\Programs"
  !insertmacro RejectLink "$INSTDIR"
  !insertmacro RejectLink "$INSTDIR\${APP}"
  !insertmacro RejectLink "$INSTDIR\${UNINSTALL}"
  !insertmacro RejectLink "${MENU}"
  IfFileExists "${MENU}" notOwned
  IfFileExists "$INSTDIR\${APP}" notOwned
  IfFileExists "$INSTDIR\${UNINSTALL}" notOwned
  ; A reinstall may find unrelated values preserved during uninstall.
  !insertmacro CheckReservedValues notOwned
  WriteUninstaller "$PLUGINSDIR\${UNINSTALL}"
  IfErrors installError
  CreateDirectory "$INSTDIR"
  IfErrors installError
  System::Call 'kernel32::CopyFileW(w "$PLUGINSDIR\${APP}", w "$INSTDIR\${APP}", i 1) i.r0'
  StrCmp $0 0 installError
  StrCpy $Created 1
  System::Call 'kernel32::CopyFileW(w "$PLUGINSDIR\${UNINSTALL}", w "$INSTDIR\${UNINSTALL}", i 1) i.r0'
  StrCmp $0 0 installError
  StrCpy $Created 2
  WriteRegStr HKCU "${KEY}" "Owner" "${ID}"
  WriteRegStr HKCU "${KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${PACKAGE_VERSION}"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\${APP}"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\${UNINSTALL}"'
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALL}" /S'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
  IfErrors installError
  !insertmacro Remember "$INSTDIR\${APP}" AppTime
  !insertmacro Remember "$INSTDIR\${UNINSTALL}" UninstallTime
  SetOutPath "$INSTDIR"
  CreateShortcut "${MENU}" "$INSTDIR\${APP}" "" "$INSTDIR\${APP}"
  IfErrors installError
  StrCpy $Created 3
  !insertmacro Remember "${MENU}" MenuTime
  Goto done
notOwned:
  !insertmacro Stop 80 "安装目录或系统入口已存在或已更改，未覆盖。"
installError:
  ; Roll back only files acquired by this invocation, never an upgrade.
  SetOutPath "$PLUGINSDIR"
  ${If} $Created >= 3
    Delete "${MENU}"
  ${EndIf}
  ${If} $Created >= 2
    !insertmacro ForgetPackage
    Delete "$INSTDIR\${UNINSTALL}"
  ${EndIf}
  ${If} $Created >= 1
    Delete "$INSTDIR\${APP}"
    RMDir "$INSTDIR"
  ${EndIf}
  !insertmacro Stop 1603 "无法完成安装，请检查权限和剩余空间。"
done:
  SetErrorLevel 0
SectionEnd

Section /o "创建桌面快捷方式" DesktopLink
  StrCmp $Updating 1 done
  IfFileExists "${DESKTOP}" done
  CreateShortcut "${DESKTOP}" "$INSTDIR\${APP}" "" "$INSTDIR\${APP}"
  IfErrors installError
  !insertmacro Remember "${DESKTOP}" DesktopTime
  Goto done
installError:
  !insertmacro Stop 1603 "无法创建桌面快捷方式。"
done:
SectionEnd

Function .onGUIInit
  ${If} $Updating == 1
    SectionSetText ${DesktopLink} ""
  ${EndIf}
FunctionEnd

!macro RemoveLink PATH TAG
  ClearErrors
  ReadRegStr $2 HKCU "${KEY}" "${TAG}"
  GetFileTime "${PATH}" $0 $1
  ${IfNot} ${Errors}
  ${AndIf} $2 == "$0:$1"
    Delete "${PATH}"
    IfErrors fail
  ${EndIf}
!macroend

Function un.RemoveStartup
  ; Only remove the exact two ASCII lines written by this packaged host.
  StrCpy $4 "$SMSTARTUP\${SCHEME}.cmd"
  ClearErrors
  FileOpen $0 "$4" r
  IfErrors keep
  FileRead $0 $1
  FileRead $0 $2
  FileReadByte $0 $3
  FileClose $0
  IfErrors 0 keep
  StrCmpS $1 "@echo off$\r$\n" 0 keep
  StrCmpS $2 'start "" "%LOCALAPPDATA%\Programs\${ID}\${APP}"$\r$\n' 0 keep
  ClearErrors
  Delete "$4"
  IfErrors fail
keep:
  ClearErrors
  Return
fail:
  !insertmacro Stop 1603 "无法清理开机启动项。"
FunctionEnd

Section "Uninstall"
  !insertmacro CheckOwner
  SetOutPath "$TEMP"
  ClearErrors
  ; Keep both ownership anchors until potentially busy shortcuts are gone.
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\${UNINSTALL}", i 0x10000, i 7, p 0, i 3, i 0, p 0) p.r0'
  StrCmp $0 -1 fail
  System::Call 'kernel32::CloseHandle(p r0)'
  !insertmacro RemoveLink "${MENU}" MenuTime
  !insertmacro RemoveLink "${DESKTOP}" DesktopTime
  Call un.RemoveStartup
  ClearErrors
  Delete "$INSTDIR\${APP}"
  IfErrors fail
  Delete "$INSTDIR\${UNINSTALL}"
  IfErrors fail
  !insertmacro ForgetPackage
  !insertmacro CheckReservedValues fail
  RMDir "$INSTDIR"
  SetErrorLevel 0
  Goto done
notOwned:
  !insertmacro Stop 80 "文件归属无法确认，未卸载。"
fail:
  !insertmacro Stop 1603 "无法完成卸载，请检查占用和权限。"
done:
SectionEnd

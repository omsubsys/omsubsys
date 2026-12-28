# Embed a requireAdministrator manifest; Blood refuses the linker flag that would.
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$manifest = [Text.Encoding]::UTF8.GetBytes(@'
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges>
      <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
    </requestedPrivileges></security>
  </trustInfo>
</assembly>
'@)
Add-Type -Namespace Omsubsys -Name Resources -MemberDefinition @'
[DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr BeginUpdateResource(string file, bool deleteExisting);
[DllImport("kernel32", SetLastError = true)]
public static extern bool UpdateResource(IntPtr update, IntPtr type, IntPtr name, ushort language, byte[] data, int size);
[DllImport("kernel32", SetLastError = true)]
public static extern bool EndUpdateResource(IntPtr update, bool discard);
'@
$update = [Omsubsys.Resources]::BeginUpdateResource($Exe, $false)
if ($update -eq [IntPtr]::Zero) { throw "cannot open $Exe for its manifest" }
# RT_MANIFEST, CREATEPROCESS_MANIFEST_RESOURCE_ID, en-US
if (-not [Omsubsys.Resources]::UpdateResource($update, [IntPtr]24, [IntPtr]1, 1033, $manifest, $manifest.Length) -or
    -not [Omsubsys.Resources]::EndUpdateResource($update, $false)) { throw "cannot embed the manifest in $Exe" }

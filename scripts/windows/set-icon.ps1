# Embed a PNG as the program's icon, resource 1.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Png)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Omsubsys -Name Icons -MemberDefinition @'
[DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr BeginUpdateResource(string file, bool deleteExisting);
[DllImport("kernel32", SetLastError = true)]
public static extern bool UpdateResource(IntPtr update, IntPtr type, IntPtr name, ushort language, byte[] data, int size);
[DllImport("kernel32", SetLastError = true)]
public static extern bool EndUpdateResource(IntPtr update, bool discard);
'@
$source = [Drawing.Image]::FromFile((Resolve-Path $Png))
$sizes = 16, 20, 24, 32, 48, 256
$images = @()
foreach ($size in $sizes) {
    $bitmap = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.DrawImage($source, 0, 0, $size, $size)
    $stream = New-Object IO.MemoryStream
    $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    $images += , $stream.ToArray()
}
$update = [Omsubsys.Icons]::BeginUpdateResource($Exe, $false)
if ($update -eq [IntPtr]::Zero) { throw "cannot open $Exe for its icon" }
# RT_GROUP_ICON's directory names each RT_ICON by id.
$group = New-Object IO.MemoryStream
$w = New-Object IO.BinaryWriter $group
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $data = $images[$i]
    $w.Write([byte]($sizes[$i] % 256)); $w.Write([byte]($sizes[$i] % 256)); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$data.Length); $w.Write([uint16]($i + 1))
    if (-not [Omsubsys.Icons]::UpdateResource($update, [IntPtr]3, [IntPtr]($i + 1), 1033, $data, $data.Length)) { throw "cannot embed an icon in $Exe" }
}
$directory = $group.ToArray()
if (-not [Omsubsys.Icons]::UpdateResource($update, [IntPtr]14, [IntPtr]1, 1033, $directory, $directory.Length) -or
    -not [Omsubsys.Icons]::EndUpdateResource($update, $false)) { throw "cannot embed the icon in $Exe" }

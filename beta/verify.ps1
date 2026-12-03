param(
    [string]$ViewerCli = (Join-Path $PSScriptRoot 'target/research/vrf-cli/Source2Viewer-CLI.exe'),
    [string]$GameDirectory = 'C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game'
)
# Config block: read-only game inspection; all generated files stay below beta/target.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[string]$Manifest = Join-Path $PSScriptRoot 'Cargo.toml'
[string]$TextureOutput = Join-Path $PSScriptRoot 'target/research/textures'
[string]$TextureFilter = 'materials/default/default_mask_tga_fde710a5.vtex_c,materials/default/default_normal_tga_7be61377.vtex_c,materials/default/default_normal_tga_4c6e7391.vtex_c,materials/default/default_ao_tga_559f1ac6.vtex_c'

function Invoke-Checked {
    param([string]$Executable, [string[]]$Arguments)
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Executable failed with exit code $LASTEXITCODE" }
}

Invoke-Checked 'cargo' @('fmt', '--manifest-path', $Manifest, '--', '--check')
Invoke-Checked 'cargo' @('test', '--manifest-path', $Manifest, '--offline')
Invoke-Checked 'cargo' @('clippy', '--manifest-path', $Manifest, '--offline', '--all-targets', '--no-deps', '--', '-D', 'warnings')
Invoke-Checked 'cargo' @('run', '--manifest-path', $Manifest, '--offline', '--example', 'verify_build', '--', $GameDirectory)
Invoke-Checked 'cargo' @('run', '--manifest-path', $Manifest, '--offline', '--example', 'verify_native_kv3', '--', (Join-Path $GameDirectory 'bin/win64/tier0.dll'))
Invoke-Checked 'cargo' @('run', '--manifest-path', $Manifest, '--offline', '--example', 'verify_assets')

if (-not (Test-Path -LiteralPath $ViewerCli -PathType Leaf)) {
    throw 'Specify -ViewerCli with the official Source2Viewer-CLI.exe path. See README.txt.'
}
foreach ($MaterialName in @('plastic', 'flat', 'metallic')) {
    Invoke-Checked $ViewerCli @('-i', (Join-Path $PSScriptRoot "materials/$MaterialName.kv3"), '--kv_flatten')
}
Invoke-Checked $ViewerCli @('-i', (Join-Path $GameDirectory 'csgo/pak01_dir.vpk'), '-o', $TextureOutput, '-d', '-f', $TextureFilter, '--texture_decode_flags', 'none', '-q')
Invoke-Checked $ViewerCli @('-i', (Join-Path $GameDirectory 'core/pak01_dir.vpk'), '-o', $TextureOutput, '-d', '-f', 'materials/dev/primary_white_color_tga_21186c76.vtex_c', '--texture_decode_flags', 'none', '-q')
Add-Type -AssemblyName System.Drawing
foreach ($Texture in @(
    @{ Name = 'default_mask_tga_fde710a5'; Expected = '255,255,255,255' },
    @{ Name = 'default_normal_tga_7be61377'; Expected = '128,128,128,255' },
    @{ Name = 'default_normal_tga_4c6e7391'; Expected = '128,128,25,255' },
    @{ Name = 'default_ao_tga_559f1ac6'; Expected = '255,255,255,255' }
)) {
    [string]$TexturePath = Join-Path $TextureOutput ('materials/default/' + $Texture.Name + '.png')
    $Bitmap = [System.Drawing.Bitmap]::new($TexturePath)
    try {
        if ($Bitmap.Width -ne 1 -or $Bitmap.Height -ne 1) { throw "Unexpected texture dimensions: $TexturePath" }
        $Pixel = $Bitmap.GetPixel(0, 0)
        [string]$Rgba = '{0},{1},{2},{3}' -f $Pixel.R, $Pixel.G, $Pixel.B, $Pixel.A
        if ($Rgba -ne $Texture.Expected) { throw "Unexpected pixels in ${TexturePath}: $Rgba" }
        Write-Output ($Texture.Name + ': RGBA=' + $Rgba)
    } finally { $Bitmap.Dispose() }
}
$WhiteBitmap = [System.Drawing.Bitmap]::new((Join-Path $TextureOutput 'materials/dev/primary_white_color_tga_21186c76.png'))
try {
    $WhitePixel = $WhiteBitmap.GetPixel(0,0)
    if ($WhitePixel.R -ne 255 -or $WhitePixel.G -ne 255 -or $WhitePixel.B -ne 255) { throw 'Core primary_white is not white' }
    Write-Output 'core primary_white: RGB=255,255,255'
} finally { $WhiteBitmap.Dispose() }
Write-Output 'Offline checks passed. In-game rendering is not verified by this script.'

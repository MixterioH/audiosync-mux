# Empacota o AudioSync Mux em uma pasta 100% autocontida e portátil para Windows x64
# (inclui ffmpeg.exe + ffprobe.exe + ffplay.exe dentro de .\bin\, sem instalar nada!).
$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$DistDir = Join-Path $RootDir "dist\audiosync-mux-windows"
$BinDir  = Join-Path $DistDir "bin"

Write-Host "==> Compilando AudioSync Mux (release)..."
Set-Location $RootDir
cargo build --release

if (Test-Path $DistDir) { Remove-Item -Recurse -Force $DistDir }
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

Copy-Item (Join-Path $RootDir "target\release\audiosync-mux.exe") (Join-Path $DistDir "audiosync-mux.exe")
Copy-Item (Join-Path $RootDir "README.md") $DistDir
Copy-Item (Join-Path $RootDir "AI_API_GUIDE.md") $DistDir

Write-Host "==> Baixando FFmpeg estático portátil (BtbN GPL Windows x64)..."
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("audiosync_ff_" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir "ffmpeg.zip"
    $Url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip"
    Invoke-WebRequest -Uri $Url -OutFile $ZipPath
    Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force

    $ExtractedBin = Get-ChildItem -Path $TmpDir -Directory -Recurse -Filter "bin" | Select-Object -First 1
    Copy-Item (Join-Path $ExtractedBin.FullName "ffmpeg.exe")  $BinDir
    Copy-Item (Join-Path $ExtractedBin.FullName "ffprobe.exe") $BinDir
    Copy-Item (Join-Path $ExtractedBin.FullName "ffplay.exe")  $BinDir
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}

Write-Host ""
Write-Host "Pacote portatil Windows criado em: $DistDir"
Write-Host "Basta copiar esta pasta para qualquer PC Windows e abrir audiosync-mux.exe (sem instalar nada!)."

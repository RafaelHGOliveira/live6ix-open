# Puts the app's FFmpeg (spec 2026-10-14-own-ffmpeg-build-design.md section 8) in tools\ffmpeg-app\:
# the release named in app\ffmpeg\release.txt, checked against app\ffmpeg\ffmpeg.exe.sha256. With -Tag,
# that release instead, unchecked, with its hash printed: for the proofs before a build is adopted.
param([string]$Tag)
$ErrorActionPreference = 'Stop'
$repo = Split-Path (Split-Path $PSScriptRoot)
$dest = "$repo\tools\ffmpeg-app"
$adopted = -not $Tag
if ($adopted) { $Tag = (Get-Content "$PSScriptRoot\release.txt" -Raw).Trim() }
$tmp = "$dest.download"
if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
New-Item -ItemType Directory -Force $tmp | Out-Null
gh release download $Tag -R RafaelHGOliveira/live6ix-local -p ffmpeg.exe -p LICENSE.txt -D $tmp
if ($LASTEXITCODE) { throw "gh release download $Tag failed" }
$hash = (Get-FileHash "$tmp\ffmpeg.exe").Hash.ToLower()
if ($adopted) {
  $want = (Get-Content "$PSScriptRoot\ffmpeg.exe.sha256" -Raw).Substring(0, 64)
  if ($hash -ne $want) {
    Remove-Item -Recurse -Force $tmp
    throw "ffmpeg.exe of $Tag is $hash; app\ffmpeg\ffmpeg.exe.sha256 says $want"
  }
}
if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
Move-Item $tmp $dest
"$Tag $hash -> $dest"

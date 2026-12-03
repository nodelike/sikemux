# Verifies that a Windows PE executable statically links the MSVC C/C++ runtime
# and imports no Visual C++ Redistributable DLLs (VCRUNTIME140*, MSVCP140*, CONCRT140*).
param(
  [Parameter(Mandatory)][string]$Path
)
$ErrorActionPreference = "Stop"

$FullPath = (Resolve-Path $Path).Path
$Data = [IO.File]::ReadAllBytes($FullPath)

if ($Data.Length -lt 0x40 -or $Data[0] -ne 0x4D -or $Data[1] -ne 0x5A) {
  throw "${FullPath}: not a PE executable"
}
$PeOff = [int][BitConverter]::ToUInt32($Data, 0x3C)
if ($Data[$PeOff] -ne 0x50 -or $Data[$PeOff + 1] -ne 0x45 -or $Data[$PeOff + 2] -ne 0 -or $Data[$PeOff + 3] -ne 0) {
  throw "${FullPath}: missing PE header"
}
$NumSections = [int][BitConverter]::ToUInt16($Data, $PeOff + 6)
$OptSize = [int][BitConverter]::ToUInt16($Data, $PeOff + 20)
$OptOff = $PeOff + 24
$Magic = [int][BitConverter]::ToUInt16($Data, $OptOff)
if ($Magic -eq 0x20B) {
  $DataDirOff = $OptOff + 112
} elseif ($Magic -eq 0x10B) {
  $DataDirOff = $OptOff + 96
} else {
  throw "${FullPath}: unknown PE optional header magic 0x$($Magic.ToString('X'))"
}

$Sections = @()
$SecOff = $OptOff + $OptSize
for ($i = 0; $i -lt $NumSections; $i++) {
  $Off = $SecOff + $i * 40
  $Sections += [PSCustomObject]@{
    VSize = [int64][BitConverter]::ToUInt32($Data, $Off + 8)
    VA    = [int64][BitConverter]::ToUInt32($Data, $Off + 12)
    RSize = [int64][BitConverter]::ToUInt32($Data, $Off + 16)
    ROff  = [int64][BitConverter]::ToUInt32($Data, $Off + 20)
  }
}

function Rva-ToOff([int64]$Rva) {
  foreach ($s in $Sections) {
    $Span = [Math]::Max($s.VSize, $s.RSize)
    if ($Rva -ge $s.VA -and $Rva -lt ($s.VA + $Span)) {
      return [int]($s.ROff + ($Rva - $s.VA))
    }
  }
  throw "${FullPath}: could not map RVA 0x$($Rva.ToString('X'))"
}

function Read-AsciiZ([int]$Off) {
  $End = $Off
  while ($End -lt $Data.Length -and $Data[$End] -ne 0) { $End++ }
  return [Text.Encoding]::ASCII.GetString($Data, $Off, $End - $Off)
}

$Imports = @()

$ImpRva = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 8)
$ImpSize = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 12)
if ($ImpRva -ne 0 -and $ImpSize -ne 0) {
  $Pos = Rva-ToOff $ImpRva
  while ($true) {
    $Ilt = [int64][BitConverter]::ToUInt32($Data, $Pos)
    $Ts = [int64][BitConverter]::ToUInt32($Data, $Pos + 4)
    $Fc = [int64][BitConverter]::ToUInt32($Data, $Pos + 8)
    $NameRva = [int64][BitConverter]::ToUInt32($Data, $Pos + 12)
    $Iat = [int64][BitConverter]::ToUInt32($Data, $Pos + 16)
    if ($Ilt -eq 0 -and $Ts -eq 0 -and $Fc -eq 0 -and $NameRva -eq 0 -and $Iat -eq 0) { break }
    $Imports += Read-AsciiZ (Rva-ToOff $NameRva)
    $Pos += 20
  }
}

$DelayRva = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 104)
$DelaySize = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 108)
if ($DelayRva -ne 0 -and $DelaySize -ne 0) {
  $Pos = Rva-ToOff $DelayRva
  while ($true) {
    $NameRva = [int64][BitConverter]::ToUInt32($Data, $Pos + 4)
    if ($NameRva -eq 0) { break }
    $Imports += Read-AsciiZ (Rva-ToOff $NameRva)
    $Pos += 32
  }
}

$Forbidden = @($Imports | Where-Object { $_ -match '^(?i)(vcruntime|msvcp|concrt|vccorlib|mfc)\d*(_\d+)?\.dll$' } | Sort-Object -Unique)
if ($Forbidden.Count -gt 0) {
  throw "${FullPath}: dynamically imports Visual C++ runtime DLLs (missing on fresh Windows installs): $($Forbidden -join ', ')"
}

Write-Host "ok: $(Split-Path -Leaf $FullPath) imports no Visual C++ runtime DLLs ($($Imports.Count) OS imports)"

# Verifies that a Windows PE executable carries all standard Sikemux icon sizes
# (16, 24, 32, 48, 64, 128, 256 px) and that Windows can extract both large and small icons.
param(
  [Parameter(Mandatory)][string]$Path,
  [switch]$RequireId1,
  [switch]$SkipWin32
)
$ErrorActionPreference = "Stop"

$FullPath = (Resolve-Path $Path).Path
$Data = [IO.File]::ReadAllBytes($FullPath)
$RequiredSizes = @(16, 24, 32, 48, 64, 128, 256)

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

$RsrcRva = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 16)
$RsrcSize = [int64][BitConverter]::ToUInt32($Data, $DataDirOff + 20)
if ($RsrcRva -eq 0 -or $RsrcSize -eq 0) {
  throw "${FullPath}: PE has no .rsrc resource section"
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

$RsrcBase = Rva-ToOff $RsrcRva

function Read-ResDir([int]$Off) {
  $NamedCount = [int][BitConverter]::ToUInt16($Data, $Off + 12)
  $IdCount = [int][BitConverter]::ToUInt16($Data, $Off + 14)
  $Entries = @()
  $Pos = $Off + 16
  $HighBit = [int64]2147483648
  $LowMask = [int64]2147483647
  for ($i = 0; $i -lt ($NamedCount + $IdCount); $i++) {
    $NameOrId = [int64][BitConverter]::ToUInt32($Data, $Pos)
    $DataOrSub = [int64][BitConverter]::ToUInt32($Data, $Pos + 4)
    $Pos += 8
    if (($NameOrId -band $HighBit) -ne 0) {
      $NOff = $RsrcBase + [int]($NameOrId -band $LowMask)
      $SLen = [int][BitConverter]::ToUInt16($Data, $NOff)
      $Key = [Text.Encoding]::Unicode.GetString($Data, $NOff + 2, $SLen * 2)
      $IsId = $false
    } else {
      $Key = [int]$NameOrId
      $IsId = $true
    }
    if (($DataOrSub -band $HighBit) -ne 0) {
      $Entries += [PSCustomObject]@{
        Key  = $Key
        IsId = $IsId
        Sub  = @(Read-ResDir ($RsrcBase + [int]($DataOrSub -band $LowMask)))
      }
    } else {
      $DOff = $RsrcBase + [int]$DataOrSub
      $DRva = [int64][BitConverter]::ToUInt32($Data, $DOff)
      $DSize = [int64][BitConverter]::ToUInt32($Data, $DOff + 4)
      $Entries += [PSCustomObject]@{
        Key  = $Key
        IsId = $IsId
        Off  = Rva-ToOff $DRva
        Size = [int]$DSize
      }
    }
  }
  return $Entries
}

$Root = @(Read-ResDir $RsrcBase)
$IconType = $Root | Where-Object { $_.IsId -and $_.Key -eq 3 } | Select-Object -First 1
$GroupType = $Root | Where-Object { $_.IsId -and $_.Key -eq 14 } | Select-Object -First 1
if (-not $IconType -or -not $GroupType) {
  throw "${FullPath}: missing RT_ICON or RT_GROUP_ICON resources"
}

$Icons = @{}
foreach ($IconEntry in $IconType.Sub) {
  if ($IconEntry.IsId -and $IconEntry.Sub.Count -gt 0) {
    $Leaf = $IconEntry.Sub[0]
    $Icons[$IconEntry.Key] = $Leaf
  }
}

$GroupEntry = $null
if ($RequireId1) {
  $GroupEntry = $GroupType.Sub | Where-Object { $_.IsId -and $_.Key -eq 1 } | Select-Object -First 1
  if (-not $GroupEntry) {
    throw "${FullPath}: missing RT_GROUP_ICON id 1 (required for window icon loading)"
  }
} else {
  $GroupEntry = $GroupType.Sub | Where-Object { $_.IsId -and $_.Key -eq 1 } | Select-Object -First 1
  if (-not $GroupEntry) {
    $GroupEntry = $GroupType.Sub | Select-Object -First 1
  }
}
if (-not $GroupEntry -or $GroupEntry.Sub.Count -eq 0) {
  throw "${FullPath}: RT_GROUP_ICON has no data"
}

$GroupLeaf = $GroupEntry.Sub[0]
$GOff = [int]$GroupLeaf.Off
$Reserved = [int][BitConverter]::ToUInt16($Data, $GOff)
$ResType = [int][BitConverter]::ToUInt16($Data, $GOff + 2)
$Count = [int][BitConverter]::ToUInt16($Data, $GOff + 4)
if ($Reserved -ne 0 -or $ResType -ne 1 -or $Count -lt $RequiredSizes.Count) {
  throw "${FullPath}: invalid RT_GROUP_ICON header (reserved=$Reserved type=$ResType count=$Count)"
}

$FoundSizes = @{}
for ($i = 0; $i -lt $Count; $i++) {
  $EOff = $GOff + 6 + $i * 14
  $W = [int]$Data[$EOff]; if ($W -eq 0) { $W = 256 }
  $H = [int]$Data[$EOff + 1]; if ($H -eq 0) { $H = 256 }
  $Bpp = [int][BitConverter]::ToUInt16($Data, $EOff + 6)
  $BytesInRes = [int][BitConverter]::ToUInt32($Data, $EOff + 8)
  $NId = [int][BitConverter]::ToUInt16($Data, $EOff + 12)
  if ($W -ne $H -or $Bpp -ne 32) {
    throw "${FullPath}: unexpected icon frame ${W}x${H}@${Bpp}bpp"
  }
  if (-not $Icons.ContainsKey($NId)) {
    throw "${FullPath}: RT_GROUP_ICON references missing RT_ICON id $NId"
  }
  $Leaf = $Icons[$NId]
  if ($Leaf.Size -ne $BytesInRes) {
    throw "${FullPath}: RT_ICON id $NId size mismatch ($($Leaf.Size) vs $BytesInRes)"
  }
  $FOff = [int]$Leaf.Off
  if ($W -eq 256) {
    $PngSig = @(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    for ($b = 0; $b -lt 8; $b++) {
      if ($Data[$FOff + $b] -ne $PngSig[$b]) {
        throw "${FullPath}: 256x256 RT_ICON id $NId is not a PNG"
      }
    }
    $PngW = ([int]$Data[$FOff + 16] -shl 24) -bor ([int]$Data[$FOff + 17] -shl 16) -bor ([int]$Data[$FOff + 18] -shl 8) -bor [int]$Data[$FOff + 19]
    $PngH = ([int]$Data[$FOff + 20] -shl 24) -bor ([int]$Data[$FOff + 21] -shl 16) -bor ([int]$Data[$FOff + 22] -shl 8) -bor [int]$Data[$FOff + 23]
    if ($PngW -ne 256 -or $PngH -ne 256) {
      throw "${FullPath}: 256x256 PNG header reports ${PngW}x${PngH}"
    }
  } else {
    $BiSize = [int][BitConverter]::ToUInt32($Data, $FOff)
    $BiWidth = [BitConverter]::ToInt32($Data, $FOff + 4)
    $BiHeight = [BitConverter]::ToInt32($Data, $FOff + 8)
    $BiPlanes = [int][BitConverter]::ToUInt16($Data, $FOff + 12)
    $BiBitCount = [int][BitConverter]::ToUInt16($Data, $FOff + 14)
    $BiComp = [int][BitConverter]::ToUInt32($Data, $FOff + 16)
    $AndStride = [int][Math]::Ceiling($W / 32.0) * 4
    $ExpectedLen = 40 + ($W * $W * 4) + ($AndStride * $W)
    if ($BiSize -ne 40 -or $BiWidth -ne $W -or $BiHeight -ne ($W * 2) -or $BiPlanes -ne 1 -or $BiBitCount -ne 32 -or $BiComp -ne 0 -or $Leaf.Size -ne $ExpectedLen) {
      throw "${FullPath}: invalid ${W}x${W} DIB header (size=$BiSize ${BiWidth}x${BiHeight} planes=$BiPlanes bpp=$BiBitCount comp=$BiComp len=$($Leaf.Size)/$ExpectedLen)"
    }
    $HasAlpha = $false
    for ($p = 3; $p -lt ($W * $W * 4); $p += 4) {
      if ($Data[$FOff + 40 + $p] -ne 0) { $HasAlpha = $true; break }
    }
    if (-not $HasAlpha) {
      throw "${FullPath}: ${W}x${W} icon frame is completely transparent"
    }
  }
  $FoundSizes[$W] = $true
}

$Missing = @($RequiredSizes | Where-Object { -not $FoundSizes.ContainsKey($_) })
if ($Missing.Count -gt 0) {
  throw "${FullPath}: missing icon sizes: $($Missing -join ', ')"
}

if (-not $SkipWin32) {
  if (-not ("SikemuxIconCheck" -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class SikemuxIconCheck {
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
  public static extern uint ExtractIconExW(string lpszFile, int nIconIndex, [Out] IntPtr[] phiconLarge, [Out] IntPtr[] phiconSmall, uint nIcons);
  [DllImport("user32.dll")]
  [return: MarshalAs(UnmanagedType.Bool)]
  public static extern bool DestroyIcon(IntPtr hIcon);
}
"@
  }
  $Large = New-Object IntPtr[] 1
  $Small = New-Object IntPtr[] 1
  $Extracted = [SikemuxIconCheck]::ExtractIconExW($FullPath, 0, $Large, $Small, 1)
  try {
    if ($Extracted -eq 0 -or $Extracted -eq [uint32]::MaxValue -or $Large[0] -eq [IntPtr]::Zero -or $Small[0] -eq [IntPtr]::Zero) {
      throw "${FullPath}: ExtractIconExW failed to extract large and small icons (count=$Extracted)"
    }
  } finally {
    if ($Large[0] -ne [IntPtr]::Zero) { [void][SikemuxIconCheck]::DestroyIcon($Large[0]) }
    if ($Small[0] -ne [IntPtr]::Zero) { [void][SikemuxIconCheck]::DestroyIcon($Small[0]) }
  }
}

Write-Host "ok: $(Split-Path -Leaf $FullPath) embeds icon sizes $($RequiredSizes -join ', ')"

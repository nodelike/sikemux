# Verifies that a Windows PE executable or installer carries a SignPath Authenticode signature.
param(
  [Parameter(Mandatory)][string]$Path,
  [Parameter(Mandatory)][ValidateSet("test-signing", "release-signing")][string]$Policy
)
$ErrorActionPreference = "Stop"

$FullPath = (Resolve-Path $Path).Path
$Sig = Get-AuthenticodeSignature -FilePath $FullPath

if (-not $Sig.SignerCertificate) {
  throw "${FullPath}: missing Authenticode signer certificate (status: $($Sig.Status))"
}
if ($Sig.Status -in @("NotSigned", "HashMismatch")) {
  throw "${FullPath}: Authenticode signature invalid (status: $($Sig.Status), message: $($Sig.StatusMessage))"
}

$Subject = $Sig.SignerCertificate.Subject
if ($Policy -eq "release-signing") {
  if ($Sig.Status -ne "Valid") {
    throw "${FullPath}: expected Valid Authenticode signature, got $($Sig.Status) ($($Sig.StatusMessage))"
  }
  if ($Subject -notmatch 'SignPath Foundation') {
    throw "${FullPath}: unexpected release signer certificate subject: $Subject"
  }
  if (-not $Sig.TimeStamperCertificate) {
    throw "${FullPath}: missing Authenticode timestamp certificate"
  }
} else {
  if ($Subject -notmatch "Test certificate for 'Sikemux \[OSS\]'") {
    throw "${FullPath}: unexpected test signer certificate subject: $Subject"
  }
}

Write-Host "ok: $(Split-Path -Leaf $FullPath) signed by $Subject (status: $($Sig.Status))"

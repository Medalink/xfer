param([Parameter(Mandatory)][string]$Path)
$signature = Get-AuthenticodeSignature -LiteralPath $Path
"$($signature.Status)|$([bool]$signature.TimeStamperCertificate)|$($signature.SignerCertificate.Subject)|$($signature.StatusMessage)"

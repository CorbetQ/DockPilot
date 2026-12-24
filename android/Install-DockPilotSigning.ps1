#requires -Version 5.1
using namespace System.Security.Cryptography
using namespace System.Security.Cryptography.X509Certificates
using namespace System.Runtime.InteropServices

# Exécuter une seule instance à la fois, depuis un poste privé.
# GitHub CLI ne propose pas de création conditionnelle pour un secret.
$ErrorActionPreference = 'Stop'
$repository = 'CorbetQ/DockPilot'
$environmentName = 'android-signing'
$secretName = 'ANDROID_SIGNING_P12'
$folder = Join-Path $env:LOCALAPPDATA 'DockPilot-Signing'
$backup = Join-Path $folder 'DockPilot-Android.p12'
$publicFile = Join-Path $folder 'DockPilot-Android.sha256'

function Read-BackupPassword {
    $first = Read-Host 'Mot de passe de la sauvegarde (16 caractères ou plus)' -AsSecureString
    $second = $null
    $a = $b = [IntPtr]::Zero
    $accepted = $false
    try {
        if ($first.Length -lt 16) { throw 'Choisissez au moins 16 caractères.' }
        $a = [Marshal]::SecureStringToBSTR($first)
        $kinds = 0
        $unique = [Collections.Generic.HashSet[char]]::new()
        for ($i = 0; $i -lt $first.Length; $i++) {
            $ch = [char]([Marshal]::ReadInt16($a, 2 * $i) -band 65535)
            if ($ch -eq [char]0) { throw 'Caractère nul interdit.' }
            [void]$unique.Add($ch)
            if ([char]::IsLower($ch)) { $kinds = $kinds -bor 1 }
            elseif ([char]::IsUpper($ch)) { $kinds = $kinds -bor 2 }
            elseif ([char]::IsDigit($ch)) { $kinds = $kinds -bor 4 }
            else { $kinds = $kinds -bor 8 }
        }
        if ($unique.Count -lt 8 -or ($first.Length -lt 24 -and $kinds -notin 7,11,13,14,15)) {
            throw 'Utilisez au moins 8 caractères distincts et 3 catégories (majuscules, minuscules, chiffres, symboles), ou une phrase de 24 caractères avec 8 caractères distincts.'
        }
        $second = Read-Host 'Confirmez le mot de passe' -AsSecureString
        $b = [Marshal]::SecureStringToBSTR($second)
        $diff = $first.Length -bxor $second.Length
        for ($i = 0; $i -lt [Math]::Min($first.Length, $second.Length); $i++) {
            $diff = $diff -bor ([Marshal]::ReadInt16($a, 2 * $i) -bxor [Marshal]::ReadInt16($b, 2 * $i))
        }
        if ($diff) { throw 'Les mots de passe diffèrent.' }
        $accepted = $true
        return $first
    } finally {
        if ($unique) { $unique.Clear() }
        if ($a -ne [IntPtr]::Zero) { [Marshal]::ZeroFreeBSTR($a) }
        if ($b -ne [IntPtr]::Zero) { [Marshal]::ZeroFreeBSTR($b) }
        if ($second) { $second.Dispose() }
        if (-not $accepted) { $first.Dispose() }
    }
}

function New-SigningBackup([Security.SecureString]$Password) {
    $rsa = $certificate = $encrypted = $stream = $null
    try {
        if ($env:OS -eq 'Windows_NT') {
            $rsa = [RSACng]::new(3072)
        } else {
            $rsa = [RSA]::Create()
            $rsa.KeySize = 3072
        }
        $request = [CertificateRequest]::new('CN=DockPilot Android', $rsa, [HashAlgorithmName]::SHA256, [RSASignaturePadding]::Pkcs1)
        $now = [DateTimeOffset]::UtcNow
        $certificate = $request.CreateSelfSigned($now.AddMinutes(-5), $now.AddYears(40))
        $encrypted = $certificate.Export([X509ContentType]::Pkcs12, $Password)
        $stream = [IO.File]::Open($backup, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $stream.Write($encrypted, 0, $encrypted.Length)
        $stream.Flush($true)
    } catch {
        throw 'Création impossible. Vérifiez les permissions du dossier et la version de .NET.'
    } finally {
        if ($stream) { $stream.Dispose() }
        if ($encrypted) { [Array]::Clear($encrypted, 0, $encrypted.Length) }
        if ($certificate) { $certificate.Dispose() }
        if ($rsa) { $rsa.Dispose() }
    }
}

function Invoke-SigningGh([switch]$Send, [switch]$Verify) {
    # Rediriger les trois flux. La valeur ne passe jamais dans les arguments de gh.
    if (-not $ghPath) { return 'unavailable' }
    $process = [Diagnostics.Process]::new()
    try {
        $start = $process.StartInfo
        $start.FileName = $ghPath
        $scope = "--repo github.com/$repository --env $environmentName"
        $start.Arguments = if ($Verify) {
            "workflow run android-signing.yml --ref main -R github.com/$repository"
        } elseif ($Send) {
            "secret set $secretName $scope"
        } else {
            "secret list $scope --json name"
        }
        $start.UseShellExecute = $false
        $start.RedirectStandardInput = $start.RedirectStandardOutput = $start.RedirectStandardError = $true
        $start.EnvironmentVariables['GH_HOST'] = 'github.com'
        $start.EnvironmentVariables['GH_PROMPT_DISABLED'] = '1'
        $start.EnvironmentVariables['GH_NO_UPDATE_NOTIFIER'] = '1'
        $start.EnvironmentVariables.Remove('GH_DEBUG')
        [void]$process.Start()
        $outTask = $process.StandardOutput.ReadToEndAsync()
        $errTask = $process.StandardError.ReadToEndAsync()
        $pipe = $process.StandardInput.BaseStream
        if ($Send) { $pipe.Write($transfer, 0, $transfer.Length) }
        $pipe.Close()
        if (-not $process.WaitForExit(60000)) {
            $process.Kill()
            return 'unavailable'
        }
        if ($process.ExitCode -ne 0) { return 'unavailable' }
        if ($Verify) { return 'started' }
        if ($Send) { return 'sent' }
        $result = $outTask.GetAwaiter().GetResult().Trim()
        if (-not ($result.StartsWith('[') -and $result.EndsWith(']'))) { return 'unavailable' }
        foreach ($entry in (ConvertFrom-Json -InputObject $result)) {
            if (-not $entry.name) { return 'unavailable' }
            if ($entry.name -eq $secretName) { return 'exists' }
        }
        return 'absent'
    } catch {
        return 'unavailable'
    } finally {
        $process.Dispose()
    }
}

function Start-SigningVerification {
    $link = "https://github.com/$repository/actions/workflows/android-signing.yml"
    if ((Invoke-SigningGh -Verify) -eq 'started') {
        Write-Host "Vérification lancée sur main. Comparez son empreinte avec celle affichée ici. $link"
    } else {
        Write-Host "Après création du secret, ouvrez ce lien et cliquez sur Run workflow pour main. Comparez les empreintes. $link"
    }
}

function Copy-SigningTransfer {
    Write-Warning "GitHub CLI est absent ou inaccessible. Vérifiez dans https://github.com/$repository/settings/environments que le secret $secretName est ABSENT de $environmentName. Ne remplacez aucun secret."
    Write-Warning "La valeur contient la clé privée sans mot de passe. Désactivez historique et synchronisation du presse-papiers Windows, fermez les gestionnaires de presse-papiers et utilisez uniquement un poste privé."
    Write-Host "Préparez « Add environment secret » dans $environmentName, avec le nom $secretName."
    $answer = Read-Host 'Après vérification de son absence, tapez COPIER pour autoriser la copie locale, sinon Entrée'
    if ($answer -cne 'COPIER') { Write-Host 'Aucune copie. La sauvegarde reste disponible.'; return }
    $value = [Text.Encoding]::ASCII.GetString($transfer)
    try {
        Set-Clipboard -Value $value
        [void](Read-Host 'Collez dans la valeur du nouveau secret, enregistrez-le puis appuyez sur Entrée pour vider le presse-papiers')
    } catch {
        throw 'Copie interrompue. Vérifiez le secret dans GitHub et effacez votre presse-papiers.'
    } finally {
        try {
            if ([string]::Equals((Get-Clipboard -Raw), $value, [StringComparison]::Ordinal)) {
                Set-Clipboard -Value ''
                Write-Host 'Presse-papiers vidé.'
            }
        } catch { Write-Warning 'Videz immédiatement votre presse-papiers et son historique.' }
        $value = $null
    }
}

for ($parent = [IO.DirectoryInfo]::new($folder); $null -ne $parent; $parent = $parent.Parent) {
    $git = Join-Path $parent.FullName '.git'
    if ([IO.File]::Exists($git) -or [IO.File]::Exists((Join-Path $git 'HEAD'))) {
        throw 'Le dossier de sauvegarde doit se trouver hors de tout dépôt Git.'
    }
}
$ghPath = (Get-Command gh -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
$exists = [IO.File]::Exists($backup)
$remote = Invoke-SigningGh
if (-not $exists -and ($remote -eq 'exists' -or [IO.File]::Exists($publicFile))) {
    throw "Une clé existe déjà. Restaurez la sauvegarde originale dans $backup. Aucun remplacement."
}

$password = $cert = $hash = $p12 = $chars = $transfer = $null
try {
    if ($exists) {
        Write-Host "Réutilisation de la sauvegarde chiffrée $backup"
        $password = Read-Host 'Mot de passe de la sauvegarde' -AsSecureString
    } else {
        Write-Host "Création de la clé de signature de $repository. Conservez le mot de passe dans un gestionnaire de mots de passe."
        $password = Read-BackupPassword
        [void][IO.Directory]::CreateDirectory($folder)
        New-SigningBackup $password
    }
    try {
        $flags = [X509KeyStorageFlags]::EphemeralKeySet -bor [X509KeyStorageFlags]::Exportable
        $cert = [X509Certificate2]::new($backup, $password, $flags)
    } catch {
        throw 'Sauvegarde illisible ou mot de passe incorrect. Aucun transfert.'
    }
    if (-not $cert.HasPrivateKey -or $cert.Subject -ne 'CN=DockPilot Android' -or $cert.SignatureAlgorithm.Value -ne '1.2.840.113549.1.1.11') {
        throw 'Le certificat de la sauvegarde ne correspond pas à la clé de signature DockPilot.'
    }
    $hash = [SHA256]::Create()
    $fingerprint = [BitConverter]::ToString($hash.ComputeHash($cert.RawData)).Replace('-', '').ToLowerInvariant()
    if ([IO.File]::Exists($publicFile)) {
        if ([IO.File]::ReadAllText($publicFile).Trim() -ne $fingerprint) {
            throw 'Empreinte différente de la clé sauvegardée. Aucun transfert.'
        }
    } else {
        [IO.File]::WriteAllText($publicFile, $fingerprint, [Text.Encoding]::ASCII)
    }
    Write-Host "Empreinte publique SHA-256 du certificat  $fingerprint"
    Write-Host "Conservez une copie chiffrée de $backup et de $publicFile dans un lieu sûr, séparément du mot de passe."
    if ($remote -eq 'exists') { throw "Le secret $secretName existe déjà dans $environmentName. Aucun remplacement." }

    # Vérifier le transfert en mémoire avant de créer le secret non remplaçable.
    $probe = $null
    try {
        $p12 = $cert.Export([X509ContentType]::Pkcs12, [string]::Empty)
        $probe = [X509Certificate2]::new($p12, [string]::Empty, [X509KeyStorageFlags]::EphemeralKeySet)
        if (-not $probe.HasPrivateKey -or $probe.Thumbprint -ne $cert.Thumbprint) { throw 'Transfert invalide.' }
    } catch {
        throw 'Impossible de relire la clé de transfert. Aucun secret créé.'
    } finally {
        if ($probe) { $probe.Dispose() }
    }
    $chars = [char[]]::new(4 * [int][Math]::Ceiling($p12.Length / 3.0))
    [void][Convert]::ToBase64CharArray($p12, 0, $p12.Length, $chars, 0)
    $transfer = [Text.Encoding]::ASCII.GetBytes($chars)
    $remote = Invoke-SigningGh
    if ($remote -eq 'exists') { throw "Le secret $secretName existe déjà dans $environmentName. Aucun remplacement." }
    if ($remote -eq 'absent' -and (Invoke-SigningGh -Send) -eq 'sent') {
        Write-Host "Secret $secretName créé pour $repository dans $environmentName."
        Start-SigningVerification
    } else {
        if ((Invoke-SigningGh) -eq 'exists') { throw "Le secret $secretName existe. Aucun nouvel envoi." }
        Copy-SigningTransfer
        Write-Host "Après création manuelle du secret, lancez Run workflow sur main et comparez les empreintes. https://github.com/$repository/actions/workflows/android-signing.yml"
    }
} finally {
    if ($transfer) { [Array]::Clear($transfer, 0, $transfer.Length) }
    if ($chars) { [Array]::Clear($chars, 0, $chars.Length) }
    if ($p12) { [Array]::Clear($p12, 0, $p12.Length) }
    if ($hash) { $hash.Dispose() }
    if ($cert) { $cert.Dispose() }
    if ($password) { $password.Dispose() }
}

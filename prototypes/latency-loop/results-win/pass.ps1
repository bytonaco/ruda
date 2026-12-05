# PROTOTYPE: one loopback pass on Windows. Viewer + Sharer as two processes, logs + CSV + GPU engine use.
#   .\results-win\pass.ps1 -Name bal-direct -Preset balanced [-ShareArgs '--hevc'] [-ViewArgs '--decoders 7'] [-Seconds 30] [-ViewEnv 'VIEW=none']
param(
    [string]$Name,
    [string]$Preset = "balanced",
    [string]$ShareArgs = "",
    [string]$ViewArgs = "",
    [string]$ShareEnv = "",
    [string]$ViewEnv = "",
    [int]$Seconds = 30
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$exe = Join-Path $root "target\release\latency-loop.exe"
$out = Join-Path $root "results-win"
$ticket = Join-Path $out "$Name.ticket"
Remove-Item $ticket -ErrorAction SilentlyContinue

function Start-Loop($mode, $argline, $envline, $log) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo $exe, "$mode $argline"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = $out
    foreach ($kv in ($envline -split ' ' | Where-Object { $_ })) { $k, $v = $kv -split '=', 2; $psi.Environment[$k] = $v }
    $p = [System.Diagnostics.Process]::Start($psi)
    $sw = [System.IO.StreamWriter]::new($log)
    $sw.AutoFlush = $true
    Register-ObjectEvent $p OutputDataReceived -Action { $Event.MessageData.WriteLine($EventArgs.Data) } -MessageData $sw | Out-Null
    Register-ObjectEvent $p ErrorDataReceived -Action { $Event.MessageData.WriteLine($EventArgs.Data) } -MessageData $sw | Out-Null
    $p.BeginOutputReadLine(); $p.BeginErrorReadLine()
    return $p
}

$view = Start-Loop "view" "--ticket $ticket --csv $Name.view.csv $ViewArgs" $ViewEnv (Join-Path $out "$Name.view.log")
$t0 = Get-Date
while (-not (Test-Path $ticket)) { Start-Sleep -Milliseconds 200; if (((Get-Date) - $t0).TotalSeconds -gt 30) { throw "no ticket" } }
$share = Start-Loop "share" "--ticket $ticket --preset $Preset $ShareArgs" $ShareEnv (Join-Path $out "$Name.share.log")

# GPU engine utilisation per process (sampled every 2 s after a 6 s warm-up)
Start-Sleep 6
$samples = @()
$end = (Get-Date).AddSeconds($Seconds - 6)
while ((Get-Date) -lt $end) {
    try {
        $c = Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction SilentlyContinue
        foreach ($s in $c.CounterSamples) {
            if ($s.InstanceName -match "pid_(\d+)_.*engtype_(\w+)" -and $s.CookedValue -gt 0) {
                $role = if ([int]$Matches[1] -eq $share.Id) { "sharer" } elseif ([int]$Matches[1] -eq $view.Id) { "viewer" } else { $null }
                if ($role) { $samples += [pscustomobject]@{ role = $role; engine = $Matches[2]; pct = $s.CookedValue } }
            }
        }
    } catch {}
    Start-Sleep 2
}
$share.Kill(); $view.Kill()
Start-Sleep 1
$n = [math]::Max(1, [math]::Floor(($Seconds - 6) / 2))
$gpu = $samples | Group-Object role, engine | ForEach-Object {
    "{0} {1}: {2:N1}%" -f $_.Group[0].role, $_.Group[0].engine, (($_.Group | Measure-Object pct -Sum).Sum / $n)
}
$gpu | Set-Content (Join-Path $out "$Name.gpu.txt")
"== $Name ($Preset $ShareArgs | view $ViewArgs $ViewEnv)"
Get-Content (Join-Path $out "$Name.share.log") | Select-String '^\s+\[enc\]|^encoder|^capture|\[sharer' | Select-Object -Last 12
Get-Content (Join-Path $out "$Name.view.log") | Select-String 'decoder ready|excluded|\[viewer\]|p50/p95' | Select-Object -Last 6
"GPU (avg engine %):"; $gpu

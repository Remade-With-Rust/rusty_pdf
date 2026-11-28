<#
.SYNOPSIS
  Paired A/B timing of two builds of the same measurement program.

.DESCRIPTION
  The one timing harness for rusty_pdf (codec-measurement section 13):
  - whole processes, pinned to one core (not core 0), High priority;
  - the arms alternate ABBA, and the leading arm alternates per round;
  - the time is what each arm reports about itself (`TIME_NS <n>`, the best of
    its in-memory loops), so process launch and file loading are excluded;
  - each arm's work counters (`ITEMS`, `BYTES`, `HASH`) must agree, or the
    comparison is void;
  - ties are excluded from the sign test, and the clock's quantum is printed;
  - `-NullArm` runs arm A against itself, to measure the floor first.

.EXAMPLE
  scripts/abba.ps1 -A target/arm-inflate-scalar/release/rusty_pdf_bench.exe `
                   -B target/arm-simd/release/rusty_pdf_bench.exe `
                   -Arguments 'corpus/pdfjs/test/pdfs --time flate 5' -Rounds 20
#>
param(
    [Parameter(Mandatory)] [string] $A,
    [string] $B,
    [Parameter(Mandatory)] [string] $Arguments,
    [int] $Rounds = 20,
    [int] $Core = 2,
    [switch] $NullArm
)
$ErrorActionPreference = 'Stop'
if ($NullArm) { $B = $A }
if (-not $B) { throw 'give -B, or -NullArm' }
$tmp = Join-Path ([IO.Path]::GetTempPath()) "abba-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null

function Invoke-Arm([string] $exe, [string] $tag) {
    $out = Join-Path $tmp "$tag.txt"
    $p = Start-Process -FilePath $exe -ArgumentList $Arguments -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $out -RedirectStandardError (Join-Path $tmp "$tag.err")
    $null = $p.Handle
    $p.ProcessorAffinity = [IntPtr](1 -shl $Core)
    $p.PriorityClass = 'High'
    $p.WaitForExit()
    if ($p.ExitCode -ne 0) { throw "$exe exited $($p.ExitCode): $(Get-Content (Join-Path $tmp "$tag.err") -Raw)" }
    $line = Get-Content $out | Where-Object { $_ -match '^CLASS' } | Select-Object -Last 1
    if ($line -notmatch 'ITEMS (\d+) BYTES (\d+) ERRORS (\d+) HASH (\w+) TIME_NS (\d+) LOOPS (\d+) QUANTUM_NS (\d+)') {
        throw "no timing line from $exe"
    }
    [pscustomobject]@{
        Work = "$($Matches[1])/$($Matches[2])/$($Matches[3])/$($Matches[4])"
        Ns = [double]$Matches[5]; Quantum = [double]$Matches[7]
    }
}

$pairs = @()
for ($r = 0; $r -lt $Rounds; $r++) {
    # ABBA, leading arm alternating: A B | B A | A B ...
    if ($r % 2 -eq 0) { $ra = Invoke-Arm $A "a$r"; $rb = Invoke-Arm $B "b$r" }
    else { $rb = Invoke-Arm $B "b$r"; $ra = Invoke-Arm $A "a$r" }
    if ($ra.Work -ne $rb.Work) { throw "work differs in round ${r}: A $($ra.Work) / B $($rb.Work)" }
    $pairs += [pscustomobject]@{ A = $ra.Ns; B = $rb.Ns; Quantum = [Math]::Max($ra.Quantum, $rb.Quantum); Work = $ra.Work }
    Write-Host ("round {0,2}: A {1,10:N0} us  B {2,10:N0} us  B/A {3:N3}" -f $r, ($ra.Ns / 1e3), ($rb.Ns / 1e3), ($rb.Ns / $ra.Ns))
}

$wins = @($pairs | Where-Object { $_.B -lt $_.A }).Count
$losses = @($pairs | Where-Object { $_.B -gt $_.A }).Count
$n = $wins + $losses
$z = if ($n -gt 0) { ($wins - $n / 2) / (0.5 * [Math]::Sqrt($n)) } else { 0 }
$minA = ($pairs | Measure-Object A -Minimum).Minimum
$minB = ($pairs | Measure-Object B -Minimum).Minimum
$ratios = $pairs | ForEach-Object { $_.B / $_.A } | Sort-Object
$median = $ratios[[int][Math]::Floor($ratios.Count / 2)]
$quantum = ($pairs | Measure-Object Quantum -Maximum).Maximum
Write-Host ''
Write-Host ("METHOD pinned core {0}, High priority, ABBA with alternating lead, {1} rounds, arm-reported Instant best-of-loops, ties excluded ({2} of {1} pairs differ), smallest gap between an arm's loop readings {3:N0} ns (an upper bound on clock resolution; Instant itself resolves ~100 ns)" -f $Core, $Rounds, $n, $quantum)
Write-Host ("WORK   items/bytes/errors/hash identical in every pair: {0}" -f $pairs[0].Work)
Write-Host ("RESULT min A {0:N1} ms, min B {1:N1} ms, A/B (min) {2:N3}x, median B/A {3:N3}, B faster {4}/{5}, z = {6:N2}" -f ($minA / 1e6), ($minB / 1e6), ($minA / $minB), $median, $wins, $n, $z)
Remove-Item -Recurse -Force $tmp

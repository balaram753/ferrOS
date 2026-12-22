$ErrorActionPreference = "Stop"

function Invoke-FerrosCase {
    param(
        [string]$Name,
        [string[]]$CargoArgs,
        [int]$ExpectedExit,
        [string[]]$RequiredPatterns
    )

    Write-Host "=== Running $Name ==="
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $output = (& cargo run @CargoArgs 2>&1 | Out-String)
    $exitCode = $LASTEXITCODE
    $ErrorActionPreference = $prevPref
    Write-Host $output
    Write-Host "Exit code: $exitCode (expected $ExpectedExit)"

    if ($exitCode -eq 124) {
        throw "FAIL [$Name]: QEMU timed out (exit code 124)"
    }
    if ($exitCode -ne $ExpectedExit) {
        throw "FAIL [$Name]: unexpected exit code $exitCode (expected $ExpectedExit)"
    }
    foreach ($pat in $RequiredPatterns) {
        if ($output -notmatch [regex]::Escape($pat)) {
            throw "FAIL [$Name]: missing expected output '$pat'"
        }
    }
    Write-Host "PASS [$Name]`n"
}

Invoke-FerrosCase -Name "stage2-normal" -CargoArgs @() -ExpectedExit 0 -RequiredPatterns @(
    "CCR.STKALIGN=true, pre-start PRIMASK=1, scheduler_started=false",
    "Exception priorities: SVCall=0x40, SysTick=0xc0, PendSV=0xe0",
    "Voluntary yield order check (len=6): PASS",
    "Task-exit handler count = 1 (expected 1): PASS",
    "Preemptive switches: total=",
    "Completed check loops:",
    "Stage 2 (context switch + round-robin): PASS"
)

Invoke-FerrosCase -Name "stage1-bss-poison" -CargoArgs @("--features", "test-bss-poison") -ExpectedExit 0 -RequiredPatterns @(
    "Stage 2 (context switch + round-robin): PASS"
)

Invoke-FerrosCase -Name "stage1-hardfault" -CargoArgs @("--features", "test-hardfault") -ExpectedExit 1 -RequiredPatterns @(
    "CFSR: 0x00010000",
    "HFSR: 0x40000000",
    "UNDEFINSTR"
)

Invoke-FerrosCase -Name "stage1-panic" -CargoArgs @("--features", "test-panic") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "deliberate test-panic"
)

Write-Host "ALL TESTS PASSED"

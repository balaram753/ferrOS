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

Write-Host "=== Running host-unit-tests ==="
$prevPref = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$hostOut = (& cargo test --target x86_64-pc-windows-msvc 2>&1 | Out-String)
$hostExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref
Write-Host $hostOut
if ($hostExit -ne 0) {
    throw "FAIL [host-unit-tests]: exit code $hostExit"
}
Write-Host "PASS [host-unit-tests]`n"

Invoke-FerrosCase -Name "stage3-normal" -CargoArgs @() -ExpectedExit 0 -RequiredPatterns @(
    "Test 2 (high prio preempt on resume): PASS",
    "Test 3 (low prio starved while high ready): PASS",
    "Test 4 (equal-prio RR within 1 slice): PASS",
    "Test 5 (preempted task stays at front): PASS",
    "Test 6 (IRQ resume preempts on ISR return): PASS",
    "Test 7 (suspend/double-resume/set_priority): PASS",
    "Test 8 (idle iterations",
    "Stage 3 (32-level priority scheduler): PASS"
)

Invoke-FerrosCase -Name "stage1-bss-poison" -CargoArgs @("--features", "test-bss-poison") -ExpectedExit 0 -RequiredPatterns @(
    "Stage 3 (32-level priority scheduler): PASS"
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

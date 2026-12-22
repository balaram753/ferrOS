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

Invoke-FerrosCase -Name "normal-boot" -CargoArgs @() -ExpectedExit 0 -RequiredPatterns @(
    ".data check = 0xcafebabe",
    ".bss  check = 0x00000000",
    "Stage 1 (boot + UART + print + panic + fault dump): PASS"
)

Invoke-FerrosCase -Name "test-bss-poison" -CargoArgs @("--features", "test-bss-poison") -ExpectedExit 0 -RequiredPatterns @(
    ".data check = 0xcafebabe",
    ".bss  check = 0x00000000",
    "Stage 1 (boot + UART + print + panic + fault dump): PASS"
)

Invoke-FerrosCase -Name "test-hardfault" -CargoArgs @("--features", "test-hardfault") -ExpectedExit 1 -RequiredPatterns @(
    "CFSR: 0x00010000",
    "HFSR: 0x40000000",
    "UNDEFINSTR"
)

Invoke-FerrosCase -Name "test-panic" -CargoArgs @("--features", "test-panic") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "deliberate test-panic"
)

Write-Host "ALL STAGE 1 TESTS PASSED"

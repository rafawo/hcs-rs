# Prints what the running test programs of this crate are doing. What can hang
# itself comes last.
param([string]$Log)

$finished = Select-String -Path $Log -Pattern '^test (\S+) \.\.\. ' |
    ForEach-Object { $_.Matches[0].Groups[1].Value }
$programs = @(Get-Process | Where-Object Path -like '*\target\debug\*')
foreach ($program in $programs) {
    "=== $($program.Name), process $($program.Id), since $($program.StartTime)"
    if ($program.Path -like '*\deps\*' -or $program.Path -like '*\build\*') {
        $names = & $program.Path --list 2>$null |
            Where-Object { $_ -match '^(\S+): test$' } | ForEach-Object { $Matches[1] }
        "not finished: $(($names | Where-Object { $_ -notin $finished }) -join ', ')"
    }
    $program.Threads | Select-Object Id, ThreadState, WaitReason, StartTime, TotalProcessorTime |
        Format-Table -AutoSize | Out-String -Width 200
}

'=== Compute systems'
hcsdiag.exe list
Get-CimInstance Win32_OperatingSystem |
    Format-List FreePhysicalMemory, FreeVirtualMemory, TotalVisibleMemorySize | Out-String
Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 15 Name, Id, WorkingSet64, CPU |
    Format-Table -AutoSize | Out-String -Width 200

'=== Events'
foreach ($name in 'System', 'Microsoft-Windows-Hyper-V-Compute-Operational',
    'Microsoft-Windows-Hyper-V-Worker-Admin', 'Microsoft-Windows-Hyper-V-VmSwitch-Operational') {
    "--- $name"
    Get-WinEvent -LogName $name -MaxEvents 25 -ErrorAction SilentlyContinue |
        Format-Table TimeCreated, Id, LevelDisplayName, Message -Wrap | Out-String -Width 250
}

$debugger = "${env:ProgramFiles(x86)}\Windows Kits\10\Debuggers\x64\cdb.exe"
if (Test-Path $debugger) {
    foreach ($program in $programs) {
        "=== Stacks of $($program.Name), process $($program.Id)"
        # The symbols are beside the program.
        & $debugger -pv -p $program.Id -lines -y (Split-Path $program.Path) -c '~*k; q'
    }
}

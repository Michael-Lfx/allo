# Windows / PowerShell 7. Only open fixtures generated in this invocation.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$dir = [IO.Directory]::CreateTempSubdirectory('flowy-xlsx-')
$previous = $env:FLOWY_EXCEL_TEST_OUTPUT
$excel = $null
function Invoke-ExcelFixtureTests {
    param([string]$Filter)
    $options = @('--nocapture', '--test-threads=1')
    if ($Filter -eq 'roundtrip_external_excel_fixture') { $options += '--ignored' }
    $output = & cargo test -p flowy-agent --locked --lib $Filter -- @options
    $result = $LASTEXITCODE
    $output | Write-Output
    if ($result -ne 0 -or -not ($output -match 'test result: ok\. [1-9]\d* passed')) {
        throw "Excel fixture tests failed or were not selected ($Filter)"
    }
}
function Assert-ExcelFixture {
    param([IO.FileInfo]$File)
    $book = $excel.Workbooks.Open($File.FullName, 0, $true)
    try {
        $excel.CalculateFullRebuild()
        $sheet = $book.Worksheets.Item(1)
        if ($File.Name -like 'formula-*') {
            $zip = [IO.Compression.ZipFile]::OpenRead($File.FullName)
            try {
                $reader = [IO.StreamReader]::new($zip.GetEntry('xl/worksheets/sheet1.xml').Open())
                try { [xml]$xml = $reader.ReadToEnd() } finally { $reader.Dispose() }
            } finally { $zip.Dispose() }
            $cell = ($xml.worksheet.sheetData.row[1].c)[2]
            $actual = $sheet.Range('C2').Value2
            if ($cell.t -eq 'b') {
                if ($actual -isnot [bool]) { throw 'Expected boolean result' }
                $actual = [int]$actual
            }
            if (($cell.t -eq 'str' -and $actual -isnot [string]) -or [string]$actual -cne [string]$cell.v) {
                throw "Recalculation mismatch ($($File.Name)) $($sheet.Range('C2').Formula) $actual / $($cell.v)"
            }
        } elseif ($File.Name -eq 'sales.xlsx') {
            $summary = $book.Worksheets.Item(2)
            if ($summary.ChartObjects().Count -ne 1 -or $summary.Range('B26').Value2 -ne 1032) {
                throw '24-hour sales report mismatch'
            }
        } else {
            $expected = if ($File.Name -eq 'charts.xlsx') { 66 } else { 436 }
            if ($sheet.ChartObjects().Count -ne 3 -or $sheet.Range('C4').Value2 -ne $expected) {
                throw "Chart workbook mismatch ($($File.Name))"
            }
            if ($File.Name -eq 'charts.xlsx') {
                $book.SaveCopyAs((Join-Path $dir.FullName 'external.xlsx'))
            }
        }
    } finally { $book.Close($false) }
}
Push-Location $root
try {
    $env:FLOWY_EXCEL_TEST_OUTPUT = $dir.FullName
    Invoke-ExcelFixtureTests 'xlsx::office_tests::'
    $excel = New-Object -ComObject Excel.Application
    $excel.Visible = $false
    $excel.DisplayAlerts = $false
    $excel.AutomationSecurity = 3
    $excel.EnableEvents = $false
    $cases = @($dir.GetFiles('formula-*.xlsx'))
    if ($cases.Count -lt 27) { throw 'Incomplete formula fixtures' }
    foreach ($case in $cases) { Assert-ExcelFixture $case }
    Assert-ExcelFixture (Get-Item -LiteralPath (Join-Path $dir.FullName 'sales.xlsx'))
    Assert-ExcelFixture (Get-Item -LiteralPath (Join-Path $dir.FullName 'charts.xlsx'))
    Invoke-ExcelFixtureTests 'roundtrip_external_excel_fixture'
    Assert-ExcelFixture (Get-Item -LiteralPath (Join-Path $dir.FullName 'external-copy.xlsx'))
    Write-Output "Excel $($excel.Version) verified $($cases.Count) formulas, 24 hours, charts and copy editing"
} finally {
    Pop-Location
    $env:FLOWY_EXCEL_TEST_OUTPUT = $previous
    if ($null -ne $excel) {
        $excel.Quit()
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($excel)
    }
    foreach ($file in $dir.GetFiles('*.xlsx')) { Remove-Item -LiteralPath $file.FullName -Force }
    $dir.Delete()
}

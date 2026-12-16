function Test-RustModuleTestFile([string]$Path) {
    [System.IO.Path]::GetFileName($Path) -cin @('tests.rs', 'property_tests.rs')
}

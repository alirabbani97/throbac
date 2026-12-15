# Builds throbac from this folder and installs it for the current user (Windows):
#
#   %LOCALAPPDATA%\Programs\throbac\throbac.exe        the app (its own copy: rebuilding here
#   %LOCALAPPDATA%\Programs\throbac\VERSION             never changes the one you are using)
#   %LOCALAPPDATA%\Programs\throbac\SOURCE              this folder (the app's Update builds here)
#   %LOCALAPPDATA%\Programs\throbac\conpty.dll          Microsoft's current ConPTY and its host:
#   %LOCALAPPDATA%\Programs\throbac\OpenConsole.exe     Windows 10's own one draws Claude badly
#   Start menu: throbac
#
# Run it again to update (throbac's Update button does). A running throbac keeps working: its
# exe is moved aside to throbac.old.exe (removed at its next start). Settings, workspaces and
# logs are never touched. -Dir <folder> installs somewhere else.
#
# Only committed code is installed. When app\ or launcher\ has uncommitted changes, the last
# commit is built from a copy under app\target\update-src (with its own target dir); this folder
# is never stashed or checked out.
#
# Needs Rust (rustup) and the Visual Studio C++ Build Tools, and Git.
param([string]$Dir = (Join-Path $env:LOCALAPPDATA 'Programs\throbac'))

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

# ConPTY from NuGet, pinned: version and the package's SHA-256 (MIT, github.com/microsoft/terminal).
$conptyVersion = '1.25.261109001'
$conptySha256 = '3D77F535DF848E44225C2A8912AC844FECB23F3057732B639F3034B587496F09'

# Runs a program, printing its output (stderr too: cargo's progress) as plain lines; throws when
# it fails. PowerShell 5 would otherwise turn stderr lines into errors.
function Invoke-Tool {
    param([string]$What, [scriptblock]$Run)
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Run 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $saved }
    if ($LASTEXITCODE -ne 0) { throw "install: $What failed (exit $LASTEXITCODE)." }
}

# Started from throbac's Update, PATH may lack rustup's folder.
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and (Test-Path $cargoBin)) { $env:Path = "$cargoBin;$env:Path" }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'install: cargo not found (install Rust from rustup.rs).' }
$tar = Join-Path $env:SystemRoot 'System32\tar.exe'

# The commit, resolved once: a commit made during the build is not half-included.
$src = $root
$target = Join-Path $root 'app\target'
$rev = (& git -C $root rev-parse HEAD 2>$null)
if ($LASTEXITCODE -eq 0 -and $rev) {
    $rev = $rev.Trim()
    $sourceDir = $root
    $dirty = (& git -C $root status --porcelain -- app launcher)
    if ($dirty) {
        $stage = Join-Path $root 'app\target\update-src'
        $src = Join-Path $stage 'tree'
        $target = Join-Path $stage 'target'
        "app\ or launcher\ has uncommitted changes; building the last commit ($($rev.Substring(0, 12))) from a copy..."
        New-Item -ItemType Directory -Force -Path $src | Out-Null
        $archive = Join-Path $stage 'tree.tar'
        Invoke-Tool 'git archive' { git -C $root archive -o $archive $rev app launcher }
        # -m: fresh mtimes, so cargo rebuilds what changed (git archive stamps the commit time).
        Invoke-Tool 'unpacking the copy' { & $tar -x -m -f $archive -C $src }
    }
} else {
    # Not a git checkout (a downloaded copy): install it as it is, with no in-app Update.
    $rev = 'unknown'
    $sourceDir = ''
}

'Building throbac (release)...'
$manifest = Join-Path $src 'app\Cargo.toml'
Invoke-Tool 'cargo build' { cargo build --release --locked -p termcode-iced --manifest-path $manifest --target-dir $target }
$built = Join-Path $target 'release\termcode-iced.exe'

# ConPTY, downloaded once into app\target and checked against the pinned hash.
$cache = Join-Path $root "app\target\conpty-$conptyVersion"
$dll = Join-Path $cache 'runtimes\win-x64\native\conpty.dll'
$host_ = Join-Path $cache 'build\native\runtimes\x64\OpenConsole.exe'
if (-not ((Test-Path $dll) -and (Test-Path $host_))) {
    "Downloading ConPTY $conptyVersion..."
    New-Item -ItemType Directory -Force -Path $cache | Out-Null
    $pkg = Join-Path $cache 'conpty.nupkg'
    $url = "https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/$conptyVersion/microsoft.windows.console.conpty.$conptyVersion.nupkg"
    Invoke-Tool 'downloading ConPTY' { & (Join-Path $env:SystemRoot 'System32\curl.exe') --fail --silent --show-error --location -o $pkg $url }
    $hash = (Get-FileHash -Algorithm SHA256 $pkg).Hash
    if ($hash -ne $conptySha256) { Remove-Item $pkg; throw "install: the ConPTY package's hash is $hash, not the pinned one." }
    Invoke-Tool 'unpacking ConPTY' { & $tar -x -f $pkg -C $cache }
}

New-Item -ItemType Directory -Force -Path $Dir | Out-Null

# A file in use (the running exe, a loaded conpty.dll) can be renamed but not replaced: the old
# one moves to *.old.* first. A file that is already the same is left alone.
function Install-File {
    param([string]$From, [string]$To)
    if ((Test-Path $To) -and (Get-FileHash $To).Hash -eq (Get-FileHash $From).Hash) { return }
    $tmp = "$To.new"
    Copy-Item -Force $From $tmp
    if (Test-Path $To) {
        $old = [IO.Path]::ChangeExtension($To, 'old' + [IO.Path]::GetExtension($To))
        Remove-Item -Force $old -ErrorAction SilentlyContinue
        Move-Item -Force $To $old
    }
    Move-Item -Force $tmp $To
}
$exe = Join-Path $Dir 'throbac.exe'
Install-File $built $exe
Install-File $dll (Join-Path $Dir 'conpty.dll')
Install-File $host_ (Join-Path $Dir 'OpenConsole.exe')
# UTF-8 without a byte-order mark: throbac reads these as plain text.
[IO.File]::WriteAllText((Join-Path $Dir 'VERSION'), "$rev`n")
[IO.File]::WriteAllText((Join-Path $Dir 'SOURCE'), "$sourceDir`n")

# Start menu entry; never replaces a shortcut that points somewhere else.
$lnk = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\throbac.lnk'
$shell = New-Object -ComObject WScript.Shell
if ((Test-Path $lnk) -and $shell.CreateShortcut($lnk).TargetPath -ne $exe) {
    "Note: $lnk exists and opens something else; left as it is."
} else {
    $s = $shell.CreateShortcut($lnk)
    $s.TargetPath = $exe
    $s.WorkingDirectory = $env:USERPROFILE
    $s.Description = 'throbac: Claude Code and terminals'
    $s.Save()
}

$short = if ($rev.Length -ge 12) { $rev.Substring(0, 12) } else { $rev }
$size = '{0:N0} MB' -f ((Get-Item $exe).Length / 1MB)
"Installed throbac $short ($size) in $Dir."
'Start it from the Start menu (search "throbac").'

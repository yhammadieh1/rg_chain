<#
.SYNOPSIS
  Commit and push updates (and optional release tag) to https://github.com/yhammadieh1/rg_chain

.EXAMPLE
  .\push-patch.ps1 -Message "fix: handle empty timestamp line"
  .\push-patch.ps1 -Message "release: v0.1.1" -Tag "v0.1.1"
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$Message,

    [Parameter(Mandatory = $false)]
    [string]$Tag,

    [Parameter(Mandatory = $false)]
    [string]$RemoteUrl = "https://github.com/yhammadieh1/rg_chain.git",

    [Parameter(Mandatory = $false)]
    [string]$Branch = "main"
)

$ErrorActionPreference = "Stop"

# Ensure we run inside the rg-chain project folder
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $ScriptDir

if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    throw "git is not installed or not in PATH."
}

# Initialize repo and remote on first run
if (-not (Test-Path ".git")) {
    Write-Host "Initializing git repository..." -ForegroundColor Cyan
    git init -b $Branch
    git remote add origin $RemoteUrl
} elseif (-not (git remote | Select-String -Quiet "^origin$")) {
    git remote add origin $RemoteUrl
}

Write-Host "Staging changes..." -ForegroundColor Cyan
git add -A

$status = git status --porcelain
if (-not $status) {
    Write-Host "No file changes to commit." -ForegroundColor Yellow
} else {
    git status --short
    Write-Host "Committing: $Message" -ForegroundColor Cyan
    git commit -m $Message
}

Write-Host "Pushing branch '$Branch' to origin..." -ForegroundColor Cyan
git push -u origin $Branch

if ($Tag) {
    Write-Host "Creating and pushing tag '$Tag' (triggers GitHub Release build)..." -ForegroundColor Cyan
    git tag -a $Tag -m $Message
    git push origin $Tag
}

Write-Host "Done! Check build status at: https://github.com/yhammadieh1/rg_chain/actions" -ForegroundColor Green

# One-time GitHub setup: branch protection for main + repo metadata.
# Requires: gh auth login (or GH_TOKEN with repo admin scope).
# Usage:  pwsh -File scripts/setup-github.ps1 -Repo bxtrxyxl/studio-bundle
param(
    [Parameter(Mandatory = $true)][string]$Repo,
    [string[]]$ExtraReviewers = @()   # e.g. @("friend_username") when the second author joins
)

$ErrorActionPreference = 'Stop'
$reviewers = @('bxtrxyxl') + $ExtraReviewers | Select-Object -Unique

# 1) Require PR + CODEOWNER approval on main, block direct pushes and force-push.
$body = @{
    required_status_checks        = @{ strict = $true; contexts = @('build-and-release') }
    enforce_admins                = $true
    required_pull_request_reviews = @{
        dismissal_restrictions          = @{}
        dismiss_stale_reviews           = $true
        require_code_owner_reviews      = $true
        required_approving_review_count = 1
        require_last_push_approval      = $false
    }
    restrictions                  = $null
    required_linear_history       = $true
    allow_force_pushes            = $false
    allow_deletions               = $false
} | ConvertTo-Json -Depth 6 -Compress

$tmp = New-TemporaryFile
Set-Content -Encoding UTF8 -Path $tmp -Value $body
try {
    gh api -X PUT "repos/$Repo/branches/main/protection" --input $tmp | Out-Null
    Write-Host "Branch protection enabled on $Repo:main (PR + CODEOWNERS review, no force-push)."
} finally {
    Remove-Item $tmp -Force -ErrorAction SilentlyContinue
}

# 2) Enable auto-delete of merged branches (keeps the repo tidy).
try { gh api -X PATCH "repos/$Repo" -f delete_branch_on_merge=true | Out-Null } catch { Write-Warning $_ }

Write-Host "Reviewers expected by CODEOWNERS: $($reviewers -join ', ')"
Write-Host "When a new author joins: add /plugins/<author>/ @<author> to .github/CODEOWNERS and re-run this script."

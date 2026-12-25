# A worktree of this repo on Windows, made and removed the same way every time.
#   pwsh -NoProfile -File scripts\worktree.ps1 new <name> [-Base <ref>]
#   pwsh -NoProfile -File scripts\worktree.ps1 remove <name>
# new: fetches origin, then branch <name> from -Base (default origin/main) in the main checkout's .worktrees\<name>.
# remove: takes the worktree away, what it built included, and deletes the branch it had checked out when origin/main
# holds it or its merged PR ended at the same commit (PRs are squashed here). It refuses, and removes nothing, while the
# worktree has uncommitted or untracked files, commits that no branch or tag holds, or a signed release (build\release-*)
# the main checkout has no copy of.
param(
  [Parameter(Mandatory)][ValidateSet('new', 'remove')][string]$Action,
  [Parameter(Mandatory)][ValidatePattern('^[\w][\w.-]*$')][string]$Name,
  [string]$Base = 'origin/main'
)
$ErrorActionPreference = 'Stop'
$main = Split-Path (git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir)
$wt = Join-Path $main ".worktrees\$Name"

function Check([string]$what) { if ($LASTEXITCODE -ne 0) { throw "$what failed ($LASTEXITCODE)" } }

git -C $main fetch -q origin; if ($LASTEXITCODE -ne 0) { Write-Warning 'git fetch origin failed: origin/main may be stale' }

if ($Action -eq 'new') {
  git -C $main worktree add --no-track -b $Name $wt $Base; Check 'git worktree add'
  "worktree $wt on $Name (from $Base)"
  exit 0
}

# Without this, git would answer for the main checkout from a folder that isn't a worktree.
if (-not (Test-Path (Join-Path $wt '.git'))) { throw "$wt is not a worktree" }
# The branch checked out there, which isn't always called <name>. Empty on a detached HEAD.
$branch = git -C $wt branch --show-current; Check "reading the branch of $wt"
if (-not $branch) {
  # With no branch, its commits may be nowhere else.
  $refs = git -C $wt for-each-ref --count=1 --contains HEAD; Check "looking for a ref that holds $wt's HEAD"
  if (-not $refs) { throw "$wt has no branch checked out and no ref holds its commit $(git -C $wt rev-parse --short HEAD): give it a branch first" }
}
# Ignored by git, so git would delete them: `release.mjs publish` and `announce` need the signed manifest and its zip.
foreach ($release in (Get-ChildItem (Join-Path $wt 'build\release-*\version-windows.json') -ErrorAction SilentlyContinue).Directory) {
  foreach ($file in Get-ChildItem $release -File | Where-Object { $_.Name -eq 'version-windows.json' -or $_.Extension -eq '.zip' }) {
    $copy = Join-Path $main "build\$($release.Name)\$($file.Name)"
    if (-not (Test-Path $copy) -or (Get-FileHash $copy).Hash -ne (Get-FileHash $file).Hash) { throw "$($release.FullName) is a signed release and the main checkout's build\ doesn't have its $($file.Name): copy it there first" }
  }
}
git -C $main worktree remove $wt; Check 'git worktree remove'
if (-not $branch) { "removed $wt; it had no branch checked out"; exit 0 }

$tip = git -C $main rev-parse "refs/heads/$branch"; Check "reading $branch"
git -C $main merge-base --is-ancestor $tip origin/main
$landed = $LASTEXITCODE -eq 0
if (-not $landed) {
  $merged = gh pr list -R RafaelHGOliveira/live6ix-open --head $branch --base main --state merged --json headRefOid --jq '.[].headRefOid' 2>$null
  $landed = $LASTEXITCODE -eq 0 -and @($merged) -contains $tip
}
if ($landed) { git -C $main branch -q -D $branch; Check "deleting $branch"; "removed $wt; branch $branch deleted: it is in origin/main" }
else { "removed $wt; branch $branch kept: origin/main doesn't hold it and no merged PR ended at its commit" }
exit 0

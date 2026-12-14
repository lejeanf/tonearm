#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
export LC_ALL=C.UTF-8

if ! diff -u - <("${here}/beta-deploy.sh" --help) <<'EOF'
Builds one or several branches, pull requests or commits, merged onto main, the way a
release is built (the trunk interface embedded in the static musl server) and puts the
result on the beta container made by deploy/beta-ct.sh. See docs/DEVELOPMENT.md, "Beta
environment".

  scripts/beta-deploy.sh [REF...]    REF: a branch, a PR number or a commit (default: main
                                     alone). Each REF is merged onto main in that order; a
                                     conflict stops before anything is built.
  scripts/beta-deploy.sh --status    what the beta runs now
  scripts/beta-deploy.sh --rollback  back to the build that ran before the last deploy
  scripts/beta-deploy.sh --build-only [REF...]   build, print the binary's path, deploy nothing

Runs in Linux (WSL), non-interactive. Settings, all optional, in ~/.config/tonearm-beta.env:
  BETA_SSH   ssh destination with key login, e.g. a ~/.ssh/config alias  (default tonearm-beta)
  BETA_URL   the address printed at the end              (default http://<BETA_SSH>:8080)
  BETA_REPO  GitHub repository for PR numbers and main   (default lejeanf/tonearm)
main, PR numbers and origin/<branch> come from GitHub; another branch is taken from this
checkout as it is here (pushed or not), else from GitHub. CHANGELOG.md and app.css are
merged by union. A PR's code (build scripts included) runs here and as root on the beta:
deploy only PRs you trust. Builds share one cache under ~/.cache/tonearm-beta.
The beta shows what it runs: a "Beta" pill in the interface, Settings > Server, and
/var/lib/tonearm/beta-build.txt.
EOF
then
  echo "FAIL: beta-deploy.sh --help changed"
  exit 1
fi
echo "beta-deploy.sh --help: ok"

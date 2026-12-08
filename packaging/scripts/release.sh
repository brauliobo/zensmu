#!/usr/bin/env bash
# Centralized public release & distribution orchestrator for zensmu.
#
# Updates all public distribution channels in one place:
#   1. Workspace metadata (Cargo.toml, Cargo.lock, packaging/copr/zensmu.spec, optional ryzen_smu.lock)
#   2. Local gate checks (rustfmt, clippy, workspace tests, ryzen_smu tarball verification)
#   3. Git tag push -> GitHub Actions `Release` (.tar.gz, .deb, .rpm, .pkg.tar.zst, Formula/zensmu.rb)
#      and `Publish APT & RPM Repositories` (GitHub Pages)
#   4. Arch PKGBUILD/.SRCINFO updates on main + AUR pushes (zensmu-git and zensmu-bin)
#   5. Optional local post-release hook (`$ZENSMU_RELEASE_POST_HOOK` or
#      `packaging/local/release-post-hook`, gitignored) and optional `packaging/local/env`
#      for private/local environment and tasks outside version control
#
# Usage:
#   packaging/scripts/release.sh VERSION [--ryzen-smu TAG] [--dry-run]
#   packaging/scripts/release.sh --sync [VERSION] [--dry-run]
#   packaging/scripts/release.sh --help
#
# Environment:
#   AUR_SSH_KEY              Optional SSH private key path added to a scoped ssh-agent for AUR pushes.
#   ZENSMU_RELEASE_POST_HOOK Optional executable run after public release sync (default:
#                            packaging/local/release-post-hook).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GH_REPO="brauliobo/zensmu"
LOCAL_DIR="${REPO_ROOT}/packaging/local"
if [[ -r "${LOCAL_DIR}/env" ]]; then
    # shellcheck source=/dev/null
    source "${LOCAL_DIR}/env"
fi
DEFAULT_HOOK="${LOCAL_DIR}/release-post-hook"

VERSION=""
RYZEN_SMU_TAG_ARG=""
MODE="release"
DRY_RUN=""

usage() {
    sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
    echo "release: $*" >&2
    exit 1
}

log() {
    echo "==> $*"
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing required command: $1"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --sync)
            MODE="sync"
            shift
            ;;
        --ryzen-smu)
            [[ $# -ge 2 ]] || die "--ryzen-smu requires a tag argument (e.g. v0.4.1)"
            RYZEN_SMU_TAG_ARG="$2"
            shift 2
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            usage >&2
            exit 2
            ;;
        *)
            [[ -z "${VERSION}" ]] || die "unexpected extra argument: $1"
            VERSION="${1#v}"
            shift
            ;;
    esac
done

for cmd in git gh cargo makepkg curl jq sha256sum awk sed; do
    need_cmd "$cmd"
done

workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_sec=1; next }
        /^\[/ { in_sec=0 }
        in_sec && /^version[[:space:]]*=/ {
            gsub(/.*=[[:space:]]*"|".*/, "")
            print
            exit
        }
    ' "$REPO_ROOT/Cargo.toml"
}

check_clean_main() {
    local repo="$1"
    [[ "$(git -C "$repo" rev-parse --abbrev-ref HEAD)" == "main" ]] || die "must be on branch 'main'"
    [[ -z "$(git -C "$repo" status --porcelain)" ]] || die "working tree is dirty"
    git -C "$repo" fetch -q origin main --tags
    local head remote
    head="$(git -C "$repo" rev-parse HEAD)"
    remote="$(git -C "$repo" rev-parse origin/main)"
    [[ "$head" == "$remote" ]] || die "local main ($head) != origin/main ($remote); pull/rebase first"
}

update_ryzen_smu_lock() {
    local repo="$1" tag="$2"
    tag="v${tag#v}"
    local ver="${tag#v}"
    local smu_repo="brauliobo/ryzen_smu"
    local tarball="ryzen-smu-dkms-src-${ver}.tar.gz"

    log "Resolving ${smu_repo} ${tag} commit and source tarball SHA256..."
    local commit obj_type url tmp sha
    commit="$(gh api "repos/${smu_repo}/git/ref/tags/${tag}" --jq '.object.sha')"
    obj_type="$(gh api "repos/${smu_repo}/git/ref/tags/${tag}" --jq '.object.type')"
    if [[ "$obj_type" == "tag" ]]; then
        commit="$(gh api "repos/${smu_repo}/git/tags/${commit}" --jq '.object.sha')"
    fi
    [[ -n "$commit" && "$commit" != "null" ]] || die "could not resolve ${smu_repo} commit for ${tag}"

    url="https://github.com/${smu_repo}/releases/download/${tag}/${tarball}"
    tmp="$(mktemp -d)"
    curl -fsSL -o "${tmp}/${tarball}" "$url" || { rm -rf "$tmp"; die "failed to download ${url}"; }
    sha="$(sha256sum "${tmp}/${tarball}" | awk '{print $1}')"
    rm -rf "$tmp"

    cat > "$repo/packaging/ryzen_smu.lock" <<EOF
# Pinned upstream driver release for zensmu's bundled ryzen_smu DKMS package.
# Consumed by zensmu-core (compile-time), packaging/scripts/fetch-ryzen-smu-dkms.sh,
# and GitHub Actions release workflows.
RYZEN_SMU_REPO="${smu_repo}"
RYZEN_SMU_VERSION="${ver}"
RYZEN_SMU_TAG="${tag}"
RYZEN_SMU_COMMIT="${commit}"
RYZEN_SMU_SRC_SHA256="${sha}"
EOF
}

verify_repo_gates() {
    local repo="$1" ver="$2"
    local dkms_tmp
    dkms_tmp="$(mktemp -d)"
    log "Verifying ryzen_smu DKMS tarball & workspace checks..."
    (
        cd "$repo"
        bash packaging/scripts/fetch-ryzen-smu-dkms.sh "$dkms_tmp" >/dev/null
        rm -rf "$dkms_tmp"
        cargo fmt --all -- --check
        cargo clippy --workspace --all-targets -- -D warnings
        cargo test --workspace --locked
    )
    [[ "$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -n1)" == "$ver" ]] || \
        die "Cargo.toml workspace version does not match $ver"
}

watch_workflow_for_sha() {
    local workflow="$1" head_sha="$2"
    local run_id=""
    for _ in $(seq 1 24); do
        run_id="$(gh run list -R "$GH_REPO" --workflow "$workflow" --limit 10 \
            --json databaseId,headSha --jq ".[] | select(.headSha == \"${head_sha}\") | .databaseId" | head -n 1 || true)"
        [[ -n "$run_id" ]] && break
        sleep 5
    done
    [[ -n "$run_id" ]] || die "no '${workflow}' workflow run found for ${head_sha}"
    log "Watching '${workflow}' workflow (run ${run_id})..."
    gh run watch "$run_id" -R "$GH_REPO" --exit-status
}

publish_pages_repos() {
    local tag="$1"
    local before_id run_id=""
    log "Publishing APT & RPM repositories to GitHub Pages for ${tag}..."
    before_id="$(gh run list -R "$GH_REPO" --workflow publish-repos.yml --limit 1 \
        --json databaseId --jq '.[0].databaseId // 0' || echo 0)"
    gh workflow run publish-repos.yml -R "$GH_REPO" --ref main -f "tag=${tag}"
    for _ in $(seq 1 24); do
        run_id="$(gh run list -R "$GH_REPO" --workflow publish-repos.yml --limit 5 \
            --json databaseId --jq ".[] | select(.databaseId > ${before_id}) | .databaseId" | head -n 1 || true)"
        [[ -n "$run_id" ]] && break
        sleep 3
    done
    [[ -n "$run_id" ]] || die "failed to locate 'Publish APT & RPM Repositories' workflow run"
    gh run watch "$run_id" -R "$GH_REPO" --exit-status
}

update_arch_files_in_repo() {
    local repo="$1" ver="$2" tag="$3"
    local git_ver tar_sha changed=0

    git_ver="$(git -C "$repo" describe --long --tags --abbrev=7 "$tag" | sed 's/^v//;s/\([^-]*-g\)/r\1/;s/-/./g')"
    tar_sha="$(gh release view "$tag" -R "$GH_REPO" --json assets \
        --jq ".assets[] | select(.name == \"zensmu-${tag}-x86_64-unknown-linux-gnu.tar.gz\") | .digest | sub(\"^sha256:\"; \"\")")"
    if [[ -z "$tar_sha" ]]; then
        local sha_file
        sha_file="$(gh release download "$tag" -R "$GH_REPO" --pattern "zensmu-${tag}-x86_64-unknown-linux-gnu.tar.gz.sha256" -O -)"
        tar_sha="$(awk '{print $1}' <<<"$sha_file")"
    fi
    [[ -n "$tar_sha" ]] || die "could not determine tarball sha256 for ${tag}"

    local git_pkgbuild="$repo/packaging/arch/PKGBUILD"
    local bin_pkgbuild="$repo/packaging/arch/zensmu-bin/PKGBUILD"

    sed -i -e "s/^pkgver=.*/pkgver=${git_ver}/" -e "s/^pkgrel=.*/pkgrel=1/" "$git_pkgbuild"
    (cd "$repo/packaging/arch" && makepkg --printsrcinfo > .SRCINFO)

    sed -i \
        -e "s/^pkgver=.*/pkgver=${ver}/" \
        -e "s/^pkgrel=.*/pkgrel=1/" \
        -e "s/^sha256sums=.*/sha256sums=('${tar_sha}')/" \
        "$bin_pkgbuild"
    (cd "$repo/packaging/arch/zensmu-bin" && makepkg --printsrcinfo > .SRCINFO)

    if ! git -C "$repo" diff --quiet packaging/arch; then
        changed=1
    fi
    return "$((1 - changed))"
}

publish_aur_pkg() {
    local pkg="$1" src_dir="$2" commit_msg="$3"
    local url="ssh://aur@aur.archlinux.org/${pkg}.git"
    [[ -z "$DRY_RUN" ]] || url="https://aur.archlinux.org/${pkg}.git"

    local work aur_trap
    work="$(mktemp -d)"
    aur_trap="$(trap -p EXIT || true)"
    trap 'rm -rf "$work"' EXIT
    git clone -q "$url" "$work/aur"
    cp "$src_dir/PKGBUILD" "$src_dir/zensmu.install" "$work/aur/"
    (
        cd "$work/aur"
        makepkg --printsrcinfo > .SRCINFO
        git add PKGBUILD zensmu.install .SRCINFO
        if git diff --cached --quiet; then
            echo "AUR '${pkg}' is already up to date"
        elif [[ -n "$DRY_RUN" ]]; then
            log "DRY RUN: AUR '${pkg}' would apply:"
            git diff --cached --stat
            git diff --cached PKGBUILD .SRCINFO
        else
            git commit -q -m "$commit_msg"
            git push origin HEAD:master
            log "Pushed '${pkg}' to AUR (${commit_msg})"
        fi
    )
    rm -rf "$work"
    trap - EXIT
    [[ -z "$aur_trap" ]] || eval "$aur_trap"
}

run_aur_updates() {
    local repo="$1" ver="$2"
    local aur_agent_pid=""
    if [[ -z "$DRY_RUN" ]] && ! ssh -o BatchMode=yes -o ConnectTimeout=5 -T aur@aur.archlinux.org help >/dev/null 2>&1; then
        [[ -n "${AUR_SSH_KEY:-}" ]] || die "AUR SSH auth failed and AUR_SSH_KEY is unset"
        eval "$(ssh-agent -s)" >/dev/null
        aur_agent_pid="$SSH_AGENT_PID"
        ssh-add "$AUR_SSH_KEY"
    fi

    local git_ver git_rel bin_rel
    git_ver="$(sed -n 's/^pkgver=//p' "$repo/packaging/arch/PKGBUILD")"
    git_rel="$(sed -n 's/^pkgrel=//p' "$repo/packaging/arch/PKGBUILD")"
    bin_rel="$(sed -n 's/^pkgrel=//p' "$repo/packaging/arch/zensmu-bin/PKGBUILD")"

    publish_aur_pkg "zensmu-git" "$repo/packaging/arch" "Update to ${git_ver}-${git_rel}"
    publish_aur_pkg "zensmu-bin" "$repo/packaging/arch/zensmu-bin" "Update to ${ver}-${bin_rel}"

    if [[ -n "$aur_agent_pid" ]]; then
        kill "$aur_agent_pid" >/dev/null 2>&1 || true
    fi
}

run_post_hook() {
    local ver="$1" tag="$2"
    local hook="${ZENSMU_RELEASE_POST_HOOK:-$DEFAULT_HOOK}"
    if [[ ! -x "$hook" ]]; then
        return 0
    fi
    if [[ -n "$DRY_RUN" ]]; then
        log "DRY RUN: would run external post-release hook: $hook"
        return 0
    fi

    log "Running external post-release hook..."
    ZENSMU_VERSION="$ver" \
    ZENSMU_TAG="$tag" \
    ZENSMU_REPO_ROOT="$REPO_ROOT" \
        "$hook" "$ver" "$tag" "$REPO_ROOT"
}

if [[ "$MODE" == "sync" ]]; then
    if [[ -z "$VERSION" ]]; then
        VERSION="$(workspace_version)"
    fi
    [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "invalid version '$VERSION' (expected X.Y.Z)"
    TAG="v${VERSION}"

    check_clean_main "$REPO_ROOT"
    git -C "$REPO_ROOT" rev-parse -q --verify "refs/tags/${TAG}" >/dev/null || die "tag ${TAG} does not exist"
    gh release view "$TAG" -R "$GH_REPO" >/dev/null 2>&1 || die "GitHub Release ${TAG} not found"

    if [[ -n "$DRY_RUN" ]]; then
        scratch="$(mktemp -d)"
        git clone -q "$REPO_ROOT" "$scratch/repo"
        if update_arch_files_in_repo "$scratch/repo" "$VERSION" "$TAG"; then
            log "DRY RUN: packaging/arch on main would update:"
            git -C "$scratch/repo" diff --stat packaging/arch
        else
            echo "packaging/arch on main is already up to date"
        fi
        run_aur_updates "$scratch/repo" "$VERSION"
        rm -rf "$scratch"
        run_post_hook "$VERSION" "$TAG"
        exit 0
    fi

    if update_arch_files_in_repo "$REPO_ROOT" "$VERSION" "$TAG"; then
        git -C "$REPO_ROOT" add packaging/arch/PKGBUILD packaging/arch/.SRCINFO \
            packaging/arch/zensmu-bin/PKGBUILD packaging/arch/zensmu-bin/.SRCINFO
        git -C "$REPO_ROOT" commit -m "chore(arch): sync zensmu-git and zensmu-bin PKGBUILDs for ${TAG} [skip ci]"
        git -C "$REPO_ROOT" push origin main
    fi

    publish_pages_repos "$TAG"
    run_aur_updates "$REPO_ROOT" "$VERSION"
    run_post_hook "$VERSION" "$TAG"
    exit 0
fi

# Full release mode
[[ -n "$VERSION" ]] || { usage >&2; exit 2; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "invalid version '$VERSION' (expected X.Y.Z)"
TAG="v${VERSION}"

check_clean_main "$REPO_ROOT"
! git -C "$REPO_ROOT" rev-parse -q --verify "refs/tags/${TAG}" >/dev/null || die "tag ${TAG} already exists"
grep -q "^## \[${TAG}\]" "$REPO_ROOT/CHANGELOG.md" || \
    die "CHANGELOG.md must contain a '## [${TAG}]' section before releasing"

prepare_release_commit() {
    local repo="$1" ver="$2"
    if [[ -n "$RYZEN_SMU_TAG_ARG" ]]; then
        update_ryzen_smu_lock "$repo" "$RYZEN_SMU_TAG_ARG"
    fi
    sed -i "/^\[workspace\.package\]/,/^\[/{s/^version = \".*\"/version = \"${ver}\"/}" "$repo/Cargo.toml"
    sed -i "s/^Version:.*/Version:        ${ver}/" "$repo/packaging/copr/zensmu.spec"
    (
        cd "$repo"
        if ! cargo update -w --offline >/dev/null 2>&1; then
            cargo update -w >/dev/null
        fi
    )
    verify_repo_gates "$repo" "$ver"
}

if [[ -n "$DRY_RUN" ]]; then
    scratch="$(mktemp -d)"
    log "DRY RUN: verifying release preparation in scratch clone (${scratch})..."
    git clone -q "$REPO_ROOT" "$scratch/repo"
    prepare_release_commit "$scratch/repo" "$VERSION"
    log "DRY RUN: release commit diff:"
    git -C "$scratch/repo" diff --stat
    rm -rf "$scratch"
    log "DRY RUN: checking AUR clones (read-only)..."
    run_aur_updates "$REPO_ROOT" "$VERSION"
    run_post_hook "$VERSION" "$TAG"
    log "DRY RUN complete — nothing pushed or tagged."
    exit 0
fi

prepare_release_commit "$REPO_ROOT" "$VERSION"

if ! git -C "$REPO_ROOT" diff --quiet; then
    git -C "$REPO_ROOT" add -A
    git -C "$REPO_ROOT" commit -m "chore(release): ${TAG}"
fi

git -C "$REPO_ROOT" tag -a "$TAG" -m "${TAG}: release"
TAG_SHA="$(git -C "$REPO_ROOT" rev-list -n 1 "$TAG")"

log "Pushing main and tag ${TAG}..."
git -C "$REPO_ROOT" push origin main "$TAG"

watch_workflow_for_sha "Release" "$TAG_SHA"
publish_pages_repos "$TAG"

log "Pulling automated Homebrew & Arch manifest sync..."
git -C "$REPO_ROOT" pull --rebase origin main

if update_arch_files_in_repo "$REPO_ROOT" "$VERSION" "$TAG"; then
    git -C "$REPO_ROOT" add packaging/arch/PKGBUILD packaging/arch/.SRCINFO \
        packaging/arch/zensmu-bin/PKGBUILD packaging/arch/zensmu-bin/.SRCINFO
    git -C "$REPO_ROOT" commit -m "chore(arch): sync zensmu-git and zensmu-bin PKGBUILDs for ${TAG} [skip ci]"
    git -C "$REPO_ROOT" push origin main
fi

run_aur_updates "$REPO_ROOT" "$VERSION"
run_post_hook "$VERSION" "$TAG"

log "Release ${TAG} published across GitHub Releases, APT/RPM Pages, Homebrew, Arch/AUR, and post-hook."

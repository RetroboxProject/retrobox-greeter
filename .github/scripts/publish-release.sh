#!/usr/bin/env bash
# Publishes the files of a build as a GitHub Release (the gh CLI).
#
#   publish-release.sh continuous DIR VERSION   the continuous pre-release
#   publish-release.sh tag TAG DIR [--prerelease]   a release of the tag
#
# DIR holds the files to publish. Two more are made here, which Retrobox's
# installer (install.sh of retrobox-core) reads: VERSION, and SHA256SUMS over
# all of them (bare names, one line each).
# GH_TOKEN (contents: write), GITHUB_REPOSITORY and GITHUB_SHA come from the
# workflow. The same file is in every Retrobox repository but
# retrobox-mangohud, and in nx-debian: keep the copies equal.
#
# The continuous release is always the tag "continuous": it is deleted and made
# again on the new commit, so that there is one release (pre-release, so
# /releases/latest never offers it) and no tag of its own per push. Its version
# is the one of continuous-version.sh.
set -euo pipefail

die() {
    printf 'publish-release: %s\n' "$*" >&2
    exit 1
}

mode="${1:-}"
case "${mode}" in
    continuous)
        dir="${2:?usage: publish-release.sh continuous DIR VERSION}"
        version="${3:?usage: publish-release.sh continuous DIR VERSION}"
        tag=continuous
        ;;
    tag)
        tag="${2:?usage: publish-release.sh tag TAG DIR [--prerelease]}"
        dir="${3:?usage: publish-release.sh tag TAG DIR [--prerelease]}"
        version="${tag#v}"
        prerelease="${4:-}"
        [[ -z "${prerelease}" || "${prerelease}" == --prerelease ]] || die "unknown option: ${prerelease}"
        ;;
    *) die "usage: publish-release.sh continuous DIR VERSION | tag TAG DIR [--prerelease]" ;;
esac
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
sha="${GITHUB_SHA:?GITHUB_SHA is not set}"

mkdir -p "${dir}"
echo "${version}" > "${dir}/VERSION"
rm -f "${dir}/SHA256SUMS"
mapfile -t names < <(find "${dir}" -maxdepth 1 -type f -printf '%P\n' | sort)
(cd "${dir}" && sha256sum -- "${names[@]}" | tee SHA256SUMS)
files=("${names[@]/#/${dir}/}" "${dir}/SHA256SUMS")

publish() {
    local notes
    local -a flags
    if [[ "${mode}" == continuous ]]; then
        # a release made again, not edited: its date is the push's, and the tag
        # moves to the commit
        gh release delete continuous --repo "${repo}" --cleanup-tag --yes 2> /dev/null || true
        notes="Continuous build of ${sha::7} (version ${version}): every push replaces it."
        notes+=$'\n\n'"It is not a release. Retrobox's installer brings it with \`--prerelease\`, and a console"
        notes+=" with \`retrobox-update --allow-prereleases\`."
        gh release create continuous --repo "${repo}" --target "${sha}" --prerelease \
            --title "Continuous build (${version})" --notes "${notes}" "${files[@]}"
    elif gh release view "${tag}" --repo "${repo}" > /dev/null 2>&1; then
        gh release upload "${tag}" "${files[@]}" --repo "${repo}" --clobber
    else
        flags=(--target "${sha}" --title "${tag}" --generate-notes)
        [[ -z "${prerelease:-}" ]] || flags+=(--prerelease)
        gh release create "${tag}" --repo "${repo}" "${flags[@]}" "${files[@]}"
    fi
}

# GitHub's API fails now and then (HTTP 500), and by then the old continuous
# release is already deleted: try again before giving up.
attempts=5
delay="${PUBLISH_RETRY_DELAY:-15}"
for ((attempt = 1; attempt <= attempts; attempt++)); do
    publish && exit 0
    ((attempt < attempts)) || break
    printf 'publish-release: attempt %d of %d failed, retrying in %d s\n' \
        "${attempt}" "${attempts}" "$((attempt * delay))" >&2
    sleep "$((attempt * delay))"
done
die "could not publish ${tag} after ${attempts} attempts"

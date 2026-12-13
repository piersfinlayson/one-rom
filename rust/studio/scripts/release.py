#!/usr/bin/env python3

# Script to publish a One ROM Studio release
#
# This script processes a set of release files for One ROM Studio,
# extracts version and target information, verifies consistency and
# calculates SHA256 checksums.  It uploads the files to the studio-vX.Y.Z GitHub
# release on piersfinlayson/one-rom, creating the release with --latest=false
# and this version's section of CHANGELOG.md as its notes.  Then it adds the
# release, with each file's download URL, to the manifest in the images
# repository.
#
# The studio-vX.Y.Z tag must already be pushed.  It requires gh, logged in.  A run
# that stops partway can be run again, and files already on the release are
# checked rather than uploaded again.
#
# Usage:
#   python release.py --input-dir <path_to_release_files> --output-dir <output_repo_root>

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from urllib.request import urlopen

# Magic values
MANIFEST_URL = "https://images.onerom.org/studio/releases.json"
EXPECTED_TARGETS = {
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "universal-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "arm-unknown-linux-gnueabihf",
}
SCHEMA_SRC = "manifest/app-schema.json"
SCHEMA_DEST = "studio/app-schema.json"
REPO = "piersfinlayson/one-rom"
CHANGELOG = Path(__file__).resolve().parent.parent / "CHANGELOG.md"
LOGIN = "pbpaste | gh auth login -h github.com --with-token"

# Characters GitHub keeps unchanged in an uploaded file's name.
SAFE_NAME = re.compile(r"[A-Za-z0-9._-]+")

def error(msg):
    print(f"ERROR: {msg}", file=sys.stderr)
    sys.exit(1)

def extract_version(filename):
    """Extract semantic version from filename."""
    match = re.search(r'(\d+\.\d+\.\d+)', filename)
    if not match:
        error(f"Could not extract version from filename: {filename}")
    return match.group(1)

def identify_target(filename):
    """Map filename to Rust target triple."""
    lower = filename.lower()
    
    if lower.endswith('.exe'):
        if 'aarch64' in lower or 'arm64' in lower:
            return 'aarch64-pc-windows-msvc'
        elif 'x86_64' in lower or 'x64' in lower or 'amd64' in lower:
            return 'x86_64-pc-windows-msvc'
        else:
            error(f"Could not determine architecture for Windows file: {filename}")
    elif lower.endswith('.dmg'):
        return 'universal-apple-darwin'
    elif lower.endswith('.deb'):
        if 'aarch64' in lower or 'arm64' in lower:
            return 'aarch64-unknown-linux-gnu'
        elif 'armhf' in lower:
            return 'arm-unknown-linux-gnueabihf'
        elif 'amd64' in lower or 'x86_64' in lower or 'x64' in lower or 'x86' in lower:
            return 'x86_64-unknown-linux-gnu'
        else:
            error(f"Could not determine architecture for Linux file: {filename}")
    else:
        error(f"Unknown file type: {filename}")

def calculate_sha256(filepath):
    """Calculate SHA256 checksum of file."""
    sha256_hash = hashlib.sha256()
    with open(filepath, "rb") as f:
        for byte_block in iter(lambda: f.read(4096), b""):
            sha256_hash.update(byte_block)
    return sha256_hash.hexdigest()

def fetch_manifest():
    """Fetch existing manifest from remote URL."""
    try:
        with urlopen(MANIFEST_URL) as response:
            return json.loads(response.read().decode('utf-8'))
    except Exception as e:
        error(f"Could not fetch manifest from {MANIFEST_URL}: {e}")

def gh(*args):
    """Runs gh and returns its output.  Exits if gh fails."""
    result = subprocess.run(["gh", *args], capture_output=True, text=True)
    if result.returncode != 0:
        error(f"gh {' '.join(args)} failed:\n{result.stderr.strip()}")
    return result.stdout

def changelog_section(version):
    """The text under the version's heading in CHANGELOG.md."""
    lines, found = [], False
    for line in CHANGELOG.read_text().splitlines():
        words = line.split()
        if words[:1] == ["##"]:
            if found:
                break
            found = words[1:2] == [f"v{version}"]
            continue
        if found:
            lines.append(line)
    notes = "\n".join(lines).strip()
    if not notes:
        error(f"{CHANGELOG} has no v{version} section")
    return notes

def assets(release_id):
    """The release's files on GitHub, by name."""
    out = gh("api", "--paginate", f"repos/{REPO}/releases/{release_id}/assets?per_page=100",
             "--jq", ".[] | {name, size, state, digest, url: .browser_download_url}")
    return {a["name"]: a for a in map(json.loads, out.splitlines())}

def upload(tag, title, notes, files):
    """Uploads the files that aren't on the tag's release, creating the
    release if it doesn't exist.  Checks every file on GitHub against its size
    and SHA-256, and returns each file's download URL, by name."""
    result = subprocess.run(["gh", "api", f"repos/{REPO}/releases/tags/{tag}", "--jq", ".id"],
                            capture_output=True, text=True)
    if result.returncode != 0:
        gh("release", "create", tag, "--repo", REPO, "--verify-tag",
           "--latest=false", "--title", title, "--notes", notes)
        print(f"Created release {tag}")
    release_id = gh("api", f"repos/{REPO}/releases/tags/{tag}", "--jq", ".id").strip()

    on_github = assets(release_id)
    extra = sorted(set(on_github) - {f['filename'] for f in files})
    if extra:
        error(f"{tag}: files on GitHub that don't belong there: {', '.join(extra)}")

    for f in files:
        if f['filename'] in on_github:
            continue
        print(f"Uploading {f['filename']}")
        gh("release", "upload", tag, str(f['filepath']), "--repo", REPO)

    on_github = assets(release_id)
    urls = {}
    for f in files:
        where = f"{tag}/{f['filename']}"
        asset = on_github.get(f['filename'])
        if asset is None:
            error(f"{where}: not on GitHub after upload")
        if asset["state"] != "uploaded":
            error(f"{where}: state is {asset['state']}")
        if asset["size"] != f['filepath'].stat().st_size:
            error(f"{where}: {asset['size']} bytes on GitHub")
        if asset.get("digest") != f"sha256:{f['sha256']}":
            error(f"{where}: SHA-256 on GitHub is {asset.get('digest')}")
        if not asset["url"].endswith("/" + f['filename']):
            error(f"{where}: URL {asset['url']} doesn't end in the file's name")
        urls[f['filename']] = asset["url"]
    return urls

def main():
    parser = argparse.ArgumentParser(description='Publish a One ROM Studio release')
    parser.add_argument('--input-dir', required=True, help='Directory containing release files')
    parser.add_argument('--output-dir', required=True, help='Output directory (repo root)')
    args = parser.parse_args()

    input_dir = Path(args.input_dir)
    output_dir = Path(args.output_dir)

    if not input_dir.exists():
        error(f"Input directory does not exist: {input_dir}")
    
    if not output_dir.exists():
        error(f"Output directory does not exist: {output_dir}")

    # Get all files in input directory
    files = [f for f in input_dir.iterdir() if f.is_file()]
    if not files:
        error(f"No files found in input directory: {input_dir}")

    # Extract versions and identify targets
    file_info = {}
    versions = set()
    
    for filepath in files:
        filename = filepath.name
        if not SAFE_NAME.fullmatch(filename):
            error(f"GitHub would change the name of {filename}")
        version = extract_version(filename)
        target = identify_target(filename)
        versions.add(version)
        
        if target in file_info:
            error(f"Duplicate target found: {target}")
        
        file_info[target] = {
            'filename': filename,
            'filepath': filepath,
            'version': version
        }

    # Verify single version
    if len(versions) != 1:
        error(f"Inconsistent versions found: {versions}")
    
    version = versions.pop()
    print(f"Version: {version}")

    # Verify all targets present
    found_targets = set(file_info.keys())
    if found_targets != EXPECTED_TARGETS:
        missing = EXPECTED_TARGETS - found_targets
        extra = found_targets - EXPECTED_TARGETS
        if missing:
            error(f"Missing targets: {missing}")
        if extra:
            error(f"Unexpected targets: {extra}")

    # Fetch existing manifest
    print(f"Fetching manifest from {MANIFEST_URL}")
    manifest = fetch_manifest()

    # Check if version already exists
    for release in manifest.get('releases', []):
        if release['version'] == version:
            error(f"Version {version} already exists in manifest")

    notes = changelog_section(version)

    files = []
    for target in sorted(EXPECTED_TARGETS):
        info = file_info[target]
        info['sha256'] = calculate_sha256(info['filepath'])
        print(f"{info['filename']} SHA256: {info['sha256']}")
        files.append(info)

    if subprocess.run(["gh", "auth", "status", "--hostname", "github.com"],
                      capture_output=True).returncode != 0:
        error(f"Not logged in to GitHub.  Run `{LOGIN}`, then run this again.")

    try:
        urls = upload(f"studio-v{version}", f"One ROM Studio v{version}", notes, files)
    finally:
        print("Log out of GitHub with `gh auth logout`.")

    platforms = [{
        'target': target,
        'filename': file_info[target]['filename'],
        'url': urls[file_info[target]['filename']],
        'sha256': file_info[target]['sha256'],
    } for target in sorted(EXPECTED_TARGETS)]

    # Add new release to manifest
    new_release = {
        'version': version,
        'path': f'v{version}',
        'platforms': platforms
    }
    
    manifest['releases'].insert(0, new_release)
    
    # Update latest for all targets
    for target in EXPECTED_TARGETS:
        manifest['latest'][target] = version

    # Write updated manifest
    manifest_path = output_dir / 'studio' / 'releases.json'
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    
    print(f"Writing manifest to {manifest_path}")
    with open(manifest_path, 'w') as f:
        json.dump(manifest, f, indent=2)
    
    print(f"Success! Release {version} added to manifest.")

    # Copy schema
    schema_src = SCHEMA_SRC
    schema_dest = output_dir / SCHEMA_DEST
    print(f"Copying schema from {schema_src} to {schema_dest}")
    shutil.copy2(schema_src, schema_dest)
    print("Schema copied successfully.")

if __name__ == '__main__':
    main()
#!/usr/bin/env python3
"""Release helpers: tag/version checks, Info.plist stamping, packaging lint.

    release.py version vX.Y.Z          print X.Y.Z, fail if it is not the workspace version
    release.py plist vX.Y.Z IN OUT     render the macOS Info.plist template
    release.py validate                lint packaging files (locales, URL scheme, workflow)
"""

import re
import sys
from pathlib import Path

LOCALES = ("en", "es", "pt-BR")
TAG = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
ROOT = Path(__file__).resolve().parent.parent


def parse_tag(tag):
    if not TAG.match(tag):
        raise ValueError(f"not a vX.Y.Z tag: {tag!r}")
    return tag[1:]


def workspace_version(cargo_toml):
    section = re.search(r"^\[workspace\.package\]\n(.*?)(?=^\[|\Z)", cargo_toml, re.S | re.M)
    match = section and re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
    if not match:
        raise ValueError("no [workspace.package] version in Cargo.toml")
    return match.group(1)


def check_tag(tag, cargo_toml):
    version = parse_tag(tag)
    current = workspace_version(cargo_toml)
    if version != current:
        raise ValueError(f"tag {tag} does not match Cargo.toml version {current}")
    return version


def render_plist(template, version):
    if "@VERSION@" not in template:
        raise ValueError("template has no @VERSION@ placeholder")
    return template.replace("@VERSION@", version)


def validate_packaging(root):
    root = Path(root)
    problems = []
    mac = root / "packaging/macos"
    for locale in LOCALES:
        if not (mac / f"{locale}.lproj/InfoPlist.strings").is_file():
            problems.append(f"missing macOS InfoPlist.strings for {locale}")
    welcome = mac / "welcome.html"
    if not welcome.is_file():
        problems.append("missing packaging/macos/welcome.html")
    else:
        for locale in LOCALES:
            if f'lang="{locale}"' not in welcome.read_text():
                problems.append(f"welcome.html has no {locale} section")
    template = mac / "Info.plist.in"
    if template.is_file():
        text = template.read_text()
        if "<string>ruda</string>" not in text or "CFBundleURLSchemes" not in text:
            problems.append("Info.plist.in does not register the ruda:// scheme")
        if "@VERSION@" not in text:
            problems.append("Info.plist.in has no @VERSION@ placeholder")
    elif (root / "packaging").exists():
        problems.append("missing packaging/macos/Info.plist.in")
    workflow = root / ".github/workflows/release.yml"
    if workflow.is_file():
        text = workflow.read_text()
        for needle in ("v[0-9]+.[0-9]+.[0-9]+", "vpk", "upload github", "--publish", "--instWelcome"):
            if needle not in text:
                problems.append(f"release.yml lacks {needle!r}")
    elif (root / "packaging").exists():
        problems.append("missing .github/workflows/release.yml")
    return problems


def main(argv):
    try:
        match argv[1:]:
            case ["version", tag]:
                print(check_tag(tag, (ROOT / "Cargo.toml").read_text()))
            case ["plist", tag, src, dst]:
                version = check_tag(tag, (ROOT / "Cargo.toml").read_text())
                Path(dst).write_text(render_plist(Path(src).read_text(), version))
            case ["validate"]:
                problems = validate_packaging(ROOT)
                for p in problems:
                    print(p, file=sys.stderr)
                return 1 if problems else 0
            case _:
                print(__doc__, file=sys.stderr)
                return 2
    except ValueError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

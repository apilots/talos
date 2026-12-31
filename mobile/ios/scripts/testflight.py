#!/usr/bin/env python3
"""Prepare Talos Release archives. Only an explicit upload contacts App Store Connect for delivery."""

import argparse
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "build/testflight"
BUNDLE = "love.talos.ios"


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def read_plist(path):
    require(path.is_file(), f"Missing {path}")
    return plistlib.loads(path.read_bytes())


def check_archive(path, build, team=None):
    props = read_plist(path / "Info.plist")["ApplicationProperties"]
    app = path / "Products/Applications/Talos.app"
    info = read_plist(app / "Info.plist")
    require(props["CFBundleIdentifier"] == info["CFBundleIdentifier"] == BUNDLE, "Unexpected bundle ID")
    require(props["CFBundleVersion"] == info["CFBundleVersion"] == build, "Unexpected build number")
    require(info["DTPlatformName"] == "iphoneos" and "arm64" in props["Architectures"], "Expected an iOS device build")
    require(set(info["UIDeviceFamily"]) == {1, 2}, "Expected iPhone and iPad")
    require(info.get("NSCameraUsageDescription"), "Missing camera purpose string")
    for key in ("CFBundleIcons", "CFBundleIcons~ipad"):
        require(info[key]["CFBundlePrimaryIcon"]["CFBundleIconName"] == "AppIcon", f"Missing {key}")
    for locale in ("zh-Hans", "en"):
        folder = app / f"{locale}.lproj"
        require((folder / "Localizable.strings").is_file(), f"Missing {locale} strings")
        require(read_plist(folder / "InfoPlist.strings").get("NSCameraUsageDescription"),
                f"Missing {locale} camera description")
    reasons = read_plist(app / "PrivacyInfo.xcprivacy")["NSPrivacyAccessedAPITypes"]
    require(any(item["NSPrivacyAccessedAPIType"] == "NSPrivacyAccessedAPICategoryUserDefaults"
                and "CA92.1" in item["NSPrivacyAccessedAPITypeReasons"] for item in reasons),
            "Missing app preferences API declaration")
    require((path / "dSYMs/Talos.app.dSYM/Contents/Resources/DWARF/Talos").is_file(), "Missing dSYM")
    if team:
        require(props.get("Team") == team and props.get("SigningIdentity"), "Wrong team or unsigned archive")
        subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app)], check=True)
    print(f"Checked {BUNDLE} {info['CFBundleShortVersionString']} ({build}), iOS {info['MinimumOSVersion']}+")
    print(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=["local", "archive", "upload"])
    parser.add_argument("--team", help="Apple Developer Program team ID")
    parser.add_argument("--build", help="Unused positive integer for this version")
    parser.add_argument("--confirm-upload", action="store_true")
    args = parser.parse_args()
    local = args.action == "local"
    require(args.confirm_upload == (args.action == "upload"), "Use --confirm-upload only with upload")
    if local:
        require(not args.team, "Local archives are always unsigned")
    else:
        require(re.fullmatch("[A-Z0-9]{10}", args.team or ""), "Specify --team with a 10-character team ID")
        require(args.build, "Specify --build explicitly for distribution")
    build = args.build or "1"
    require(re.fullmatch("[1-9][0-9]{0,3}", build), "Use a build number from 1 to 9999")
    os.chdir(ROOT)
    if Path("/Applications/Xcode.app/Contents/Developer").is_dir():
        os.environ.setdefault("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")
    folder = OUT / ("local" if local else args.team) / build
    archive = folder / "Talos.xcarchive"
    if args.action != "upload":
        if not local:
            require(not archive.exists(), "Archive already exists. Check it before choosing another build number.")
        folder.mkdir(parents=True, exist_ok=True)
        signing = ["CODE_SIGNING_ALLOWED=NO"] if local else [
            "CODE_SIGN_STYLE=Automatic", f"DEVELOPMENT_TEAM={args.team}", "-allowProvisioningUpdates"]
        subprocess.run(["xcodebuild", "-project", "Talos.xcodeproj", "-scheme", "Talos",
                        "-configuration", "Release", "-destination", "generic/platform=iOS",
                        "-derivedDataPath", str(OUT / "DerivedData"), "-onlyUsePackageVersionsFromResolvedFile",
                        "-archivePath", str(archive), f"CURRENT_PROJECT_VERSION={build}", *signing, "archive"], check=True)
    check_archive(archive, build, args.team)
    if local:
        print("Unsigned local check only. No provisioning or upload.")
        return
    if args.action == "archive":
        print("Signed archive ready for review. No upload.")
        return
    options = folder / "Upload.plist"
    options.write_bytes(plistlib.dumps({
        "method": "app-store-connect", "destination": "upload", "teamID": args.team,
        "signingStyle": "automatic", "manageAppVersionAndBuildNumber": False,
        "testFlightInternalTestingOnly": True, "uploadSymbols": True,
    }))
    subprocess.run(["xcodebuild", "-exportArchive", "-archivePath", str(archive),
                    "-exportOptionsPlist", str(options), "-exportPath", str(folder / "Delivery"),
                    "-allowProvisioningUpdates"], check=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)

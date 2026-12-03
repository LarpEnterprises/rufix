#!/usr/bin/env python3
"""Regenerate data/windows-iso-sha256.json from Microsoft's published tables.

Usage: python3 scripts/update-iso-checksums.py > data/windows-iso-sha256.json

Reads the "Verify your download" SHA-256 table on the Windows 11 x64 and Arm64
software-download pages, and takes the build and language names from the
public SKU listing, so each entry joins to exactly one downloadable SKU.
Review the diff before committing.
"""
import json, re, sys, urllib.request, uuid

API = "https://www.microsoft.com/software-download-connector/api"
UA = "Rufix checksum updater (+https://github.com/LarpEnterprises/rufix)"
PAGES = [
    ("https://www.microsoft.com/en-us/software-download/windows11", "x64"),
    ("https://www.microsoft.com/en-us/software-download/windows11arm64", "arm64"),
]


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read().decode("utf-8", "replace")


def main():
    entries = []
    for page, arch in PAGES:
        html = get(page)
        edition = re.search(r'id="product-edition".*?<option value="(\d+)"', html, re.S).group(1)
        version = re.search(r"Version (\d\dH\d)", html).group(1)
        skus = json.loads(get(
            f"{API}/getskuinformationbyproductedition?profile=606624d44113&ProductEditionId={edition}"
            f"&SKU=undefined&friendlyFileName=undefined&Locale=en-US&sessionID={uuid.uuid4()}"))["Skus"]
        builds = {re.search(r"\d{5}\.\d+", s["ProductDisplayName"]).group(0) for s in skus}
        if len(builds) != 1:
            sys.exit(f"{page}: expected one build, got {builds}")
        build = builds.pop()
        names = {s["LocalizedLanguage"] for s in skus}
        rows = re.findall(r"<tr><td>([^<]+)</td><td>([0-9A-Fa-f]{64})</td></tr>", html)
        for label, sha in rows:
            lang = " ".join(label.split()).removesuffix(" 64-bit")
            if lang == "English":
                lang = "English (United States)"
            if lang not in names:
                sys.exit(f"{page}: table language {lang!r} has no SKU")
            entries.append(dict(file_name=None, sha256=sha.lower(), product=f"Windows 11 {version}",
                                release="11", language=lang, arch=arch, build=build))
        if len(rows) != len(skus):
            sys.exit(f"{page}: {len(rows)} table rows for {len(skus)} SKUs")
    entries.sort(key=lambda e: (e["arch"], e["language"]))
    doc = {
        "_comment": "Official SHA-256 values Microsoft publishes under 'Verify your download' on "
                    "https://www.microsoft.com/en-us/software-download/windows11 and /windows11arm64. "
                    "Languages use the download API's LocalizedLanguage names. "
                    "Regenerate with scripts/update-iso-checksums.py; see README 'Updating the checksum database'.",
        "entries": entries,
    }
    json.dump(doc, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()

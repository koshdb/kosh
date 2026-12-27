"""Check all composed AppStream screenshots before exporting the Flatpak."""
import gzip
from pathlib import Path
import sys
import xml.etree.ElementTree as ET


def check(files: Path) -> None:
    app_id = "cd.cc.kosh.Kosh"
    info = files / "share" / "app-info"
    declared = ET.parse(files / "share" / "metainfo" / f"{app_id}.metainfo.xml")
    with gzip.open(info / "xmls" / f"{app_id}.xml.gz") as stream:
        composed = ET.parse(stream)
    expected = declared.findall(".//screenshots/screenshot")
    published = composed.findall(".//screenshots/screenshot")
    if not expected or len(published) != len(expected):
        raise ValueError(f"Mirrored {len(published)} out of {len(expected)} screenshots")
    prefix = "https://dl.flathub.org/media/"
    sources = []
    for item in published:
        images = item.findall("image")
        originals = [img for img in images if img.get("type") == "source"]
        if len(originals) != 1:
            raise ValueError("Each screenshot must have one original image")
        for image in images:
            url = (image.text or "").strip()
            path = url.removeprefix(prefix)
            if not url.startswith(prefix) or path.startswith("/") or ".." in path.split("/"):
                raise ValueError("Unexpected screenshot URL")
            mirrored = info / "media" / path
            if not mirrored.is_file() or mirrored.stat().st_size == 0:
                raise ValueError(f"Missing mirrored image {path}")
        sources.append(originals[0].text)
    if len(set(sources)) != len(expected):
        raise ValueError("Repeated original image in AppStream metadata")
    print(f"Verified {len(expected)} mirrored screenshots including all thumbnails")


if __name__ == "__main__":
    check(Path(sys.argv[1]))

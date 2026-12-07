"""Screenshot the status-page mockups.

Run from anywhere, after build.py:

    python3 docs/mockups/src/render.py

Writes docs/mockups/status-{up|down}-{1440|390}-{dark|light}.png.
Chrome is CHROME_PATH, or the first of google-chrome / chromium on PATH.
The PNGs already in docs/mockups are the reference shots; running this replaces them.
"""

import os
import pathlib
import shutil

from playwright.sync_api import sync_playwright

R = pathlib.Path(__file__).resolve().parent


def find_chrome():
    env = os.environ.get("CHROME_PATH") or os.environ.get("CHROME_BIN")
    if env and pathlib.Path(env).is_file():
        return env
    for name in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"):
        found = shutil.which(name)
        if found:
            return found
    raise SystemExit("Chrome or Chromium not found. Install one, or set CHROME_PATH.")


def main():
    chrome = find_chrome()
    with sync_playwright() as p:
        b = p.chromium.launch(executable_path=chrome)
        for s in ["up", "down"]:
            for t in ["dark", "light"]:
                for w in [1440, 390]:
                    pg = b.new_page(viewport={"width": w, "height": 800}, device_scale_factor=2 if w == 390 else 1)
                    pg.goto((R / f"status-{s}-{t}.html").as_uri())
                    pg.wait_for_timeout(300)
                    out = R.parent / f"status-{s}-{w}-{t}.png"
                    pg.screenshot(path=str(out), full_page=True)
                    pg.close()
                    print(out.name)
        b.close()


if __name__ == "__main__":
    main()

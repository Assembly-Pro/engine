"""Rebuild the bundled font library (assets/fonts/library) from google/fonts.

Usage: python3 build.py <google-fonts checkout at SHA> <out dir> [family ...]   (needs fontTools 4.60+)

Naming families rebuilds only those. An entry's optional options dict can pin another google/fonts
commit ("sha", e.g. for static files the current tree no longer carries; the checkout must hold them
at that path) and the date it was added ("added").

Static source files are copied unchanged. Variable source files are cut into static instances with
fontTools' instancer (updateFontNames=True), because the text engines render each face at its
default design-space location; only families with no Reserved Font Name are instanced (OFL 1.1 §3).
Writes the font files, one license file per family and an `.attribution` sidecar per font, and
prints the ATTRIBUTION.md rows.
"""

import re
import shutil
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

SHA = "cc5661d43cd4f9aad5567033a8e15ca28dc35c86"
WEIGHTS = {"Regular": 400, "Medium": 500, "SemiBold": 600, "Bold": 700, "ExtraBold": 800, "Black": 900}

# (family, google/fonts dir, author, role, [(output file, source file, style or None for a copy)][, options])
def var(prefix, src, styles, italic_src=None, italic_styles=()):
    out = [(f"{prefix}-{s}.ttf", src, s) for s in styles]
    out += [(f"{prefix}-{'Italic' if s == 'Regular' else s + 'Italic'}.ttf", italic_src, s) for s in italic_styles]
    return out

def copy(*names):
    return [(n, n, None) for n in names]

LIBRARY = [
    ("Roboto", "ofl/roboto", "The Roboto Project Authors", "neutral sans",
     var("Roboto", "Roboto[wdth,wght].ttf", ["Regular", "Medium", "Bold", "Black"], "Roboto-Italic[wdth,wght].ttf", ["Regular"])),
    ("Montserrat", "ofl/montserrat", "The Montserrat Project Authors", "geometric sans, captions",
     var("Montserrat", "Montserrat[wght].ttf", ["Regular", "Medium", "SemiBold", "Bold", "ExtraBold", "Black"], "Montserrat-Italic[wght].ttf", ["Regular"])),
    ("Poppins", "ofl/poppins", "The Poppins Project Authors (Indian Type Foundry)", "geometric sans, captions",
     copy("Poppins-Regular.ttf", "Poppins-Italic.ttf", "Poppins-Medium.ttf", "Poppins-SemiBold.ttf", "Poppins-Bold.ttf", "Poppins-ExtraBold.ttf", "Poppins-Black.ttf")),
    ("Noto Sans", "ofl/notosans", "The Noto Project Authors", "Latin/Greek/Cyrillic/Vietnamese coverage",
     var("NotoSans", "NotoSans[wdth,wght].ttf", ["Regular", "Bold"], "NotoSans-Italic[wdth,wght].ttf", ["Regular", "Bold"])),
    ("Oswald", "ofl/oswald", "The Oswald Project Authors (Vernon Adams et al.)", "condensed display",
     var("Oswald", "Oswald[wght].ttf", ["Regular", "Medium", "SemiBold", "Bold"])),
    ("Bebas Neue", "ofl/bebasneue", "Dharma Type", "condensed all-caps display", copy("BebasNeue-Regular.ttf")),
    ("Anton", "ofl/anton", "The Anton Project Authors (Vernon Adams et al.)", "heavy impact-style display for shorts", copy("Anton-Regular.ttf")),
    ("Archivo Black", "ofl/archivoblack", "The Archivo Black Project Authors (Omnibus-Type)", "heavy wide display", copy("ArchivoBlack-Regular.ttf")),
    ("Luckiest Guy", "apache/luckiestguy", "Astigmatic", "playful heavy display for shorts", copy("LuckiestGuy-Regular.ttf")),
    ("Noto Serif", "ofl/notoserif", "The Noto Project Authors", "text serif (Regular is assets/fonts/NotoSerif-Regular.ttf)",
     var("NotoSerif", "NotoSerif[wdth,wght].ttf", ["Bold"], "NotoSerif-Italic[wdth,wght].ttf", ["Regular", "Bold"])),
    ("EB Garamond", "ofl/ebgaramond", "The EB Garamond Project Authors (Georg Duffner, Octavio Pardo)", "classic book serif",
     var("EBGaramond", "EBGaramond[wght].ttf", ["Regular", "SemiBold", "Bold"], "EBGaramond-Italic[wght].ttf", ["Regular"])),
    ("DM Serif Display", "ofl/dmserifdisplay", "Colophon Foundry, Frank Grießhammer (Adobe Source Serif)", "high-contrast display serif",
     copy("DMSerifDisplay-Regular.ttf", "DMSerifDisplay-Italic.ttf")),
    ("JetBrains Mono", "ofl/jetbrainsmono", "The JetBrains Mono Project Authors", "monospace (Regular is assets/fonts/JetBrainsMono-Regular.ttf)",
     var("JetBrainsMono", "JetBrainsMono[wght].ttf", ["Bold"])),
    ("Nunito", "ofl/nunito", "The Nunito Project Authors (Vernon Adams, Jacques Le Bailly)", "rounded sans",
     var("Nunito", "Nunito[wght].ttf", ["Regular", "SemiBold", "Bold", "ExtraBold", "Black"])),
    ("Caveat", "ofl/caveat", "The Caveat Project Authors (Impallari Type)", "handwritten", var("Caveat", "Caveat[wght].ttf", ["Regular", "Bold"])),
    ("Permanent Marker", "apache/permanentmarker", "Font Diner", "marker handwriting", copy("PermanentMarker-Regular.ttf")),
    ("Pacifico", "ofl/pacifico", "The Pacifico Project Authors (Vernon Adams et al.)", "brush script", copy("Pacifico-Regular.ttf")),
    ("Noto Sans Arabic", "ofl/notosansarabic", "The Noto Project Authors", "Arabic coverage", var("NotoSansArabic", "NotoSansArabic[wdth,wght].ttf", ["Regular", "Bold"])),
    ("Noto Sans Hebrew", "ofl/notosanshebrew", "The Noto Project Authors", "Hebrew coverage", var("NotoSansHebrew", "NotoSansHebrew[wdth,wght].ttf", ["Regular", "Bold"])),
    ("Noto Sans Devanagari", "ofl/notosansdevanagari", "The Noto Project Authors", "Devanagari coverage",
     var("NotoSansDevanagari", "NotoSansDevanagari[wdth,wght].ttf", ["Regular", "Bold"])),
    ("Noto Sans Thai", "ofl/notosansthai", "The Noto Project Authors", "Thai coverage", var("NotoSansThai", "NotoSansThai[wdth,wght].ttf", ["Regular", "Bold"])),
]

# Caption style faces (spec 097 item 9). Families with a Reserved Font Name ship static files only.
CAPTIONS = {"added": "2026-11-20"}
# Last google/fonts commit that still carried the static Playfair Display files (removed in 70b0fc8a89).
PLAYFAIR_STATIC = {"added": "2026-11-20", "sha": "10a708073179c32928eb894e53465fca8106772f"}
LIBRARY += [
    ("League Spartan", "ofl/leaguespartan", "The League Spartan Project Authors (The League of Moveable Type)", "geometric display sans, captions",
     var("LeagueSpartan", "LeagueSpartan[wght].ttf", ["Bold", "ExtraBold", "Black"]), CAPTIONS),
    ("TikTok Sans", "ofl/tiktoksans", "TikTok Inc.", "short-form platform sans, captions",
     var("TikTokSans", "TikTokSans[opsz,slnt,wdth,wght].ttf", ["SemiBold", "Bold", "ExtraBold", "Black"]), CAPTIONS),
    ("Instrument Serif", "ofl/instrumentserif", "The Instrument Serif Project Authors (Instrument)", "condensed editorial serif, captions",
     copy("InstrumentSerif-Regular.ttf", "InstrumentSerif-Italic.ttf"), CAPTIONS),
    ("Playfair Display", "ofl/playfairdisplay", "The Playfair Display Project Authors (Claus Eggers Sorensen)", "high-contrast display serif, captions",
     [(n, f"static/{n}", None) for n in ("PlayfairDisplay-Bold.ttf", "PlayfairDisplay-Italic.ttf", "PlayfairDisplay-BoldItalic.ttf")], PLAYFAIR_STATIC),
    ("Fraunces", "ofl/fraunces", "The Fraunces Project Authors (Undercase Type)", "soft old-style display serif, captions",
     var("Fraunces", "Fraunces[SOFT,WONK,opsz,wght].ttf", ["Black"], "Fraunces-Italic[SOFT,WONK,opsz,wght].ttf", ["Regular", "Black"]), CAPTIONS),
    ("Young Serif", "ofl/youngserif", "The Young Serif Project Authors (Noir Blanc Rouge)", "heavy soft serif, captions", copy("YoungSerif-Regular.ttf"), CAPTIONS),
    ("Abril Fatface", "ofl/abrilfatface", "TypeTogether", "fat face display serif, captions", copy("AbrilFatface-Regular.ttf"), CAPTIONS),
    ("Shrikhand", "ofl/shrikhand", "Jonny Pinhorn", "chunky retro italic display, captions", copy("Shrikhand-Regular.ttf"), CAPTIONS),
    ("Bangers", "ofl/bangers", "The Bangers Project Authors (Vernon Adams)", "comic display, captions", copy("Bangers-Regular.ttf"), CAPTIONS),
    ("Lilita One", "ofl/lilitaone", "Juan Montoreano", "rounded heavy display, captions", copy("LilitaOne-Regular.ttf"), CAPTIONS),
    ("Righteous", "ofl/righteous", "Astigmatic (Brian J. Bonislawsky)", "retro geometric display, captions", copy("Righteous-Regular.ttf"), CAPTIONS),
    ("Bungee", "ofl/bungee", "The Bungee Project Authors (David Jonathan Ross)", "signage display, captions", copy("Bungee-Regular.ttf"), CAPTIONS),
    ("Rubik Mono One", "ofl/rubikmonoone", "The Rubik Project Authors (Hubert & Fischer)", "heavy wide caps display, captions", copy("RubikMonoOne-Regular.ttf"), CAPTIONS),
    ("Rubik", "ofl/rubik", "The Rubik Project Authors (Hubert & Fischer)", "rounded-corner sans, captions", var("Rubik", "Rubik[wght].ttf", ["Bold", "Black"]), CAPTIONS),
    ("Barlow Condensed", "ofl/barlowcondensed", "The Barlow Project Authors (Jeremy Tribby)", "condensed sports sans, captions",
     copy("BarlowCondensed-ExtraBold.ttf", "BarlowCondensed-ExtraBoldItalic.ttf"), CAPTIONS),
    ("Syne", "ofl/syne", "The Syne Project Authors (Bonjour Monde)", "wide art-school display, captions", var("Syne", "Syne[wght].ttf", ["ExtraBold"]), CAPTIONS),
    ("Unbounded", "ofl/unbounded", "The Unbounded Project Authors (NaN)", "wide rounded display, captions", var("Unbounded", "Unbounded[wght].ttf", ["Black"]), CAPTIONS),
    ("Space Mono", "ofl/spacemono", "The Space Mono Project Authors (Colophon Foundry)", "display monospace, captions",
     copy("SpaceMono-Regular.ttf", "SpaceMono-Bold.ttf"), CAPTIONS),
    ("Special Elite", "apache/specialelite", "Astigmatic", "typewriter, captions", copy("SpecialElite-Regular.ttf"), CAPTIONS),
    ("Press Start 2P", "ofl/pressstart2p", "The Press Start 2P Project Authors (CodeMan38)", "8-bit pixel, captions", copy("PressStart2P-Regular.ttf"), CAPTIONS),
    ("VT323", "ofl/vt323", "The VT323 Project Authors (Peter Hull)", "terminal pixel, captions", copy("VT323-Regular.ttf"), CAPTIONS),
    ("Silkscreen", "ofl/silkscreen", "The Silkscreen Project Authors (Jason Kottke)", "small pixel caps, captions",
     copy("Silkscreen-Regular.ttf", "Silkscreen-Bold.ttf"), CAPTIONS),
    ("UnifrakturMaguntia", "ofl/unifrakturmaguntia", "j. 'mach' wust, Peter Wiegel", "blackletter, captions", copy("UnifrakturMaguntia-Book.ttf"), CAPTIONS),
    ("Rye", "ofl/rye", "Sorkin Type Co", "western display, captions", copy("Rye-Regular.ttf"), CAPTIONS),
    ("Patrick Hand", "ofl/patrickhand", "Patrick Wagesreiter", "neat handwriting, captions", copy("PatrickHand-Regular.ttf"), CAPTIONS),
    ("Gochi Hand", "ofl/gochihand", "Juan Pablo del Peral", "chalk/marker handwriting, captions", copy("GochiHand-Regular.ttf"), CAPTIONS),
]


def main(src, out, *only):
    src, out = Path(src), Path(out)
    rows = []
    for family, gdir, author, role, files, *opts in LIBRARY:
        if only and family not in only:
            continue
        opts = opts[0] if opts else {}
        sha = opts.get("sha", SHA)
        apache = gdir.startswith("apache/")
        lic_id = "Apache-2.0" if apache else "OFL-1.1"
        lic_file = f"{'LICENSE' if apache else 'OFL'}-{family.replace(' ', '')}.txt"
        shutil.copyfile(src / gdir / ("LICENSE.txt" if apache else "OFL.txt"), out / lic_file)
        for name, source, style in files:
            url = f"https://github.com/google/fonts/blob/{sha}/{gdir}/{source}"
            if style is None:
                shutil.copyfile(src / gdir / source, out / name)
                note = "Unmodified font file"
            else:
                font = TTFont(src / gdir / source)
                axes = {a.axisTag: None for a in font["fvar"].axes}  # None pins an axis at its default
                axes["wght"] = WEIGHTS[style]
                if "wdth" in axes:
                    axes["wdth"] = 100
                instancer.instantiateVariableFont(font, axes, inplace=True, updateFontNames=True)
                tidy = "opsz" in axes  # the instancer names an optical-size default ("9pt Black"); keep plain style names
                if tidy:
                    for rec in font["name"].names:
                        if rec.nameID in (1, 2, 3, 4, 6, 17):
                            rec.string = " ".join(re.sub(r"\d+pt", "", rec.toUnicode()).split())
                font.save(out / name)
                note = f"Static instance ({', '.join(f'{k}={v}' for k, v in axes.items() if v is not None)}) cut from the variable source with fontTools varLib.instancer (assets/fonts/library/build.py); outlines unchanged" + (
                    "; optical-size tag dropped from the style names" if tidy else "")
            path = f"assets/fonts/library/{name}"
            (out / f"{name}.attribution").write_text(
                f"asset:        {name}\n"
                f"title:        {family} {name.rsplit('-', 1)[1][:-4]} (bundled font library)\n"
                f"author:       {author}\n"
                f"source:       {url}\n"
                f"license:      {lic_id}\n"
                f"license-file: assets/fonts/library/{lic_file}\n"
                f"added:        {opts.get('added', '2026-11-19')} by Claude (agent) for Assembly Pro\n"
                f"notes:        {note}. Bundled via include_bytes! in the text engine (crates/text/src/library.rs), native builds only; role: {role}.\n"
            )
            rows.append(f"| `{path}` | {author} | {url} | {lic_id} (`assets/fonts/library/{lic_file}`) |")
    print("\n".join(rows))


if __name__ == "__main__":
    main(*sys.argv[1:])

# Project icons

Every window in Attaché's rail has a picture beside it, two rows tall in the
TUI. By default it is the repository's initials on a colour worked out from
its name. A project can have a real icon instead — its app icon, an emoji, or
letters and a colour of the person's choosing — by naming it in one file.

This document is written so that an agent can do the whole job: read it,
find each project's icon, copy it into place and fill the file in.

**Attaché never looks for an icon itself.** Neither the apps nor attache-host
search a repository for an app icon, a favicon or anything else; they only
read what the file says (the owner's ruling, 2026-12-03). Which picture a
project gets is the person's choice. Finding candidates is the job of
whoever fills the file in, and the second half of this document is how.

## The file

The `[[icon]]` tables of `~/.config/attache/config.toml`, on the machine where the
folders are — for a remote host, on that host. The same file holds
Attaché's other settings: add `[[icon]]` tables and leave everything else
in it as it is. (Before attache-host 0.3.35 icons had a file of their own,
`~/.config/attache-icons.toml`; attache-host moves one it finds into
`attache.toml`.) The Mac app, the TUI and the phone all read it
through `attache-host icons`, so every client shows the same pictures.

```toml
# A project's own app icon, copied into ~/.config/attache/icons/.
[[icon]]
folder = "~/Code/Attache"
image = "~/.config/attache/icons/attache.png"

# An emoji.
[[icon]]
folder = "~/Code/notes"
emoji = "📝"

# Letters and a colour of your own.
[[icon]]
folder = "~/dotfiles"
letters = "Df"
colour = "#4f8a5b"

# Only a colour: the usual initials, on this colour.
[[icon]]
folder = "~/Code/scratch"
colour = "#7a5bb5"
```

### The rules

- `folder` is required, and is a full path: it starts with `/` or `~/`.
- An icon covers its folder and every folder under it. When two entries both
  hold a window's folder, the deeper one wins — so `~/Code/app/docs` can have
  a picture of its own inside `~/Code/app`.
- Give exactly one of `image`, `emoji` or `letters`, optionally with
  `colour`; or `colour` alone.
- `image` is a full path to a **PNG, JPEG, GIF or WebP** file of at most
  **1 MiB**. SVG, ICNS, ICO and PDF are not read: convert them to PNG first
  (below). About 256 × 256 pixels is plenty; the picture is drawn a few
  dozen pixels across.
- `emoji` is a short piece of text, normally one emoji.
- `letters` is one or two characters.
- `colour` is `#rrggbb`. `color` is read too.
- A folder with no entry gets the initials of its repository, or an outline
  when it is in no repository.

### Where to keep the images

Copy each picture into `~/.config/attache/icons/` (for example
`~/.config/attache/icons/attache.png`) and point `image` there, rather than
pointing into the project. A project moves and renames its own icon files;
the copy stays where the file says. The folder and the TOML file are plain
files the person can keep in their dotfiles.

### Checking it

```sh
~/.local/bin/attache-host icons
```

prints one line per entry, then `{"icons":N}`. An entry that cannot be used
says why, for example
`{"folder":"/Users/me/Code/app","why":"`image` does not exist"}`, and is
skipped by every client. attache-host 0.3.29 or later is needed; an older one
answers with its usage text.

### When the clients notice

The TUI reads the file when it starts and again whenever the rail's menu is
opened with a right-click, so after editing the file, right-click the rail
once. A changed image under the same path is read again only when the TUI
restarts.

## Finding a project's icon

This part is for whoever fills the file in. Look in the project; the first
place that has a real app icon usually wins. Prefer the icon of the app the
project *is*, and be careful with the traps listed after the table.

| Project kind | Where its icon usually is |
|---|---|
| Xcode, asset catalog | `*.xcassets/AppIcon.appiconset/` — take the largest PNG (`icon_512.png`, `icon_1024x1024.png`, …); `Contents.json` names them |
| Xcode, Icon Composer (macOS 26 / iOS 26) | `AppIcon.icon/` — a folder of layers plus `icon.json`, not a picture. Use the composited icon from a built app instead: `<App>.app/Contents/Resources/AppIcon.icns` in the build products, converted below |
| A built macOS app | `<App>.app/Contents/Resources/*.icns` (the file named by `CFBundleIconFile` in `Info.plist`) |
| Android | the icon `AndroidManifest.xml` names: `android:icon="@mipmap/<name>"` → `res/mipmap-xxxhdpi/<name>.png`. The name is not always `ic_launcher` — read the manifest |
| Tauri | `src-tauri/icons/icon.png` |
| Electron | `build/icon.png`, or the `icon` in `package.json`'s build config |
| Flutter | `ios/Runner/Assets.xcassets/AppIcon.appiconset/` or `android/app/src/main/res/mipmap-xxxhdpi/` |
| Website | `public/` or `static/`: `apple-touch-icon.png`, `icon.png`, `favicon.svg`, `favicon.ico` |
| Documentation site | `docs/assets/icon.png` or `logo.png` |

Traps seen in real repositories:

- **Icons of other products.** A repository that makes videos or marketing
  for several apps holds all their icons (`products/*/assets/icon.png`).
  None of them is the project's own.
- **A helper's icon instead of the app's.** A repository with a main app and
  a helper may have two `AppIcon.appiconset` folders; take the main app's.
- **Menu bar and toolbar images.** `MenuBarIcon.imageset`, template images
  and monochrome glyphs are not the app icon.
- **Cached or vendored repositories.** An icon under a cache, `Vendor/`,
  `node_modules/` or a checkout of someone else's project belongs to them.
- **Several projects in one folder.** The file is keyed by folder, so
  projects that share a folder share a picture.

### Converting

macOS has what is needed:

```sh
# ICNS, a large PNG, JPEG, TIFF → a 256 px PNG
sips -s format png -Z 256 AppIcon.icns --out ~/.config/attache/icons/app.png

# SVG → PNG (Quick Look renders it)
qlmanage -t -s 256 -o /tmp favicon.svg && mv /tmp/favicon.svg.png ~/.config/attache/icons/site.png
```

### A project with no icon

Use an emoji or letters entry, or make a picture. This Swift script draws an
emoji on a rounded gradient, which is what the owner's projects without an
icon were given:

```swift
// swiftc -O -o make-icon make-icon.swift
// ./make-icon ~/.config/attache/icons/notes.png 📝 5fcf7a 228a4c
import AppKit
let a = CommandLine.arguments  // <out.png> <emoji> <top colour> <bottom colour>
func colour(_ hex: String) -> NSColor {
    var v: UInt64 = 0; Scanner(string: hex).scanHexInt64(&v)
    return NSColor(srgbRed: CGFloat((v >> 16) & 255) / 255, green: CGFloat((v >> 8) & 255) / 255,
                   blue: CGFloat(v & 255) / 255, alpha: 1)
}
let size = 256
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                           bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let rect = NSRect(x: 20, y: 20, width: CGFloat(size) - 40, height: CGFloat(size) - 40)
NSGradient(starting: colour(a[3]), ending: colour(a[4]))!
    .draw(in: NSBezierPath(roundedRect: rect, xRadius: 50, yRadius: 50), angle: -90)
let text = NSAttributedString(string: a[2], attributes: [.font: NSFont(name: "Apple Color Emoji", size: 128)!])
let b = text.size()
text.draw(at: NSPoint(x: (CGFloat(size) - b.width) / 2, y: (CGFloat(size) - b.height) / 2 + 4))
NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: a[1]))
```

## Asking an agent to do it

A prompt that works:

> Read `docs/project-icons.md` in the Attache repository. For every project
> in the `[[project]]` tables of `~/.config/attache/config.toml` (and any folder I name), find the
> project's own app icon, convert it to a 256 px PNG in
> `~/.config/attache/icons/`, and add an `[[icon]]` entry to
> the `[[icon]]` tables of `~/.config/attache/config.toml`, leaving the rest of that file as it is. For a project with no icon, make one with
> the script in the document. Show me the pictures before you finish, then
> run `~/.local/bin/attache-host icons` and make sure no line has a `why`.

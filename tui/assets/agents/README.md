# Agent badges

The small picture laid on the bottom-right corner of a window's project icon
in the rail, saying which agent runs there. Built into the binary
(`include_bytes!` in `src/rail.rs`).

Each is a 128 px PNG: the agent's mark on a rounded chip of its own colour,
so it reads on a dark and a light terminal alike. The marks are the provider
icons from [CodexBar](https://github.com/steipete/CodexBar)
(`Sources/CodexBar/Resources/`, MIT licence); the marks themselves are the
trademarks of their owners and are used only to say which agent is running.

Made with `make-badges.swift` (macOS; `swiftc -O -o make-badges make-badges.swift`):

```sh
R=<CodexBar checkout>/Sources/CodexBar/Resources
./make-badges claude.png $R/ProviderIcon-claude.svg D97757 FFFFFF 0.66
./make-badges codex.png  $R/Brand-ProviderIcon-codex.png none none 1.0
./make-badges agy.png    $R/Brand-ProviderIcon-antigravity.png FFFFFF none 0.72
./make-badges gemini.png $R/ProviderIcon-gemini.svg FFFFFF 4F8BF5 0.68
./make-badges grok.png   $R/ProviderIcon-grok.svg 111111 FFFFFF 0.62
```

Arguments: output, source mark (SVG or PNG), chip colour (`none` for a mark
that is its own chip), the colour to paint a one-colour mark (`none` to keep
its colours), and how much of the chip the mark fills.

## Marks with no chip (`marks/`)

The agents dashboard shows an agent by its mark alone, with nothing square
behind it (the owner's ruling, 2026-12-08). Claude's is not a file: it is
Claude Code's pixel crab, drawn in `src/dashboard.rs`. Codex's badge is its
own cloud and is used as it is. The rest were made with the two tools here
(macOS; `swiftc -O -o <tool> <tool>.swift`):

```sh
R=<CodexBar checkout>/Sources/CodexBar/Resources
./make-marks marks/agy.png    $R/ProviderIcon-antigravity.svg agy.png 0.72
./make-marks marks/gemini.png $R/ProviderIcon-gemini.svg '#4F8BF5' 1
./strip      marks/grok.png   grok.png 9A9A9A
```

`make-marks` draws the SVG's shape and colours it either with one colour or
from the badge's own drawing of the mark (Antigravity's gradient, smoothed so
the badge's pale anti-aliased edge does not come along); `strip` takes the
light mark off Grok's dark chip.

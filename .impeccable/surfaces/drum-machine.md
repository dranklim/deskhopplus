---
version: 1
slug: "drum-machine"
primary_target: "drum-machine/index.html"
related_targets: []
---

# Drum Machine — surface brief

Scope: a standalone, self-contained browser instrument. It is separate from the
DeskHopPlus hardware configuration page. Visitor mode: Experience.

Audience and job: someone who wants to sketch a beat without installing
software. Task: toggle a few steps, set the tempo, and hear the loop.

Constraints: no external assets, fonts, libraries, or network requests. Sound is
synthesized in the browser with Web Audio. Four voices, one 16-step pattern,
and an adjustable tempo keep the instrument intentionally small.

## Direction contract

THESIS: A compact rhythm instrument for quick sessions and tactile
pattern-making, shaped by portable field-recording instruments and their
labeled control panels.

OWN-WORLD: Warm paper ground around a matte charcoal instrument surface.
Printed track labels, olive step keys, and small safety-orange playhead marks
carry the palette. A calm serif title contrasts with compact, legible instrument
labels. No external type or decorative hardware imagery.

FIRST VIEWPORT: At 1440×900, the instrument and its full 16-step pattern fit
comfortably in one view. The heading and short instruction sit above a single
dark instrument panel. Transport and tempo lead; four labeled drum lanes follow.
At narrow widths, each lane becomes two rows of eight usable steps without
horizontal page scrolling.

SIGNATURE INTERACTION: Tapping a step switches that drum hit on or off. Pressing
Play starts the synthesized loop; the orange marker follows the beat. Tapping a
track name auditions that voice. Tempo changes affect the running loop.

MOTION: One restrained 120ms ease marks active steps and transport state.
Playhead changes are immediate; reduced-motion preference removes transitions.

BUILD PATH: Code-led. The assigned direction is The Field Kit; the concept roll
was degraded, with no external challengers or quality-bar boards.

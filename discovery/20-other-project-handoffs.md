# Other project handoffs

**Created:** 2026-11-29  
**Purpose:** directory of the additional project-specific AI handoffs created alongside the ReSkate backporter discovery notebook.

Each linked handoff lives in the root of its own repository as `CLAUDE.md`, except ReSkatePlus, which uses its existing `CLAUDE.md` to include `PROJECT_CONTEXT.md` and `AGENTS.md`.

## Project handoff links

| Project | Repository | Handoff |
|---|---|---|
| CodeImage desktop/editor fork | `d3vn10/codeimage` | [CLAUDE.md](https://github.com/d3vn10/codeimage/blob/main/CLAUDE.md) |
| Skate executable compatibility research | `d3vn10/skate-fingerprinter` | [CLAUDE.md](https://github.com/d3vn10/skate-fingerprinter/blob/main/CLAUDE.md) |
| ReSkatePlus SDK/runtime | `d3vn10/ReSkatePlus` | [CLAUDE.md](https://github.com/d3vn10/ReSkatePlus/blob/main/CLAUDE.md) and [PROJECT_CONTEXT.md](https://github.com/d3vn10/ReSkatePlus/blob/main/PROJECT_CONTEXT.md) |
| ReSkate Studio+ authoring tool | `d3vn10/studio-plus-one` | [CLAUDE.md](https://github.com/d3vn10/studio-plus-one/blob/master/CLAUDE.md) |
| 2010 Rust Rewrite Mashup | `d3vn10/2010-rust-rewrite-mashup` | [CLAUDE.md](https://github.com/d3vn10/2010-rust-rewrite-mashup/blob/main/CLAUDE.md) |
| ReSkate Music Packer | `d3vn10/ReSkateMusicPacker` | [CLAUDE.md](https://github.com/d3vn10/ReSkateMusicPacker/blob/main/CLAUDE.md) |
| The Swarm | `d3vn10/swarm-login_fix` | [CLAUDE.md](https://github.com/d3vn10/swarm-login_fix/blob/main/CLAUDE.md) |
| Steam Game Idler Plus | `d3vn10/steam-idler-plus` | [CLAUDE.md](https://github.com/d3vn10/steam-idler-plus/blob/main/CLAUDE.md) |
| YimMenuV2 | `d3vn10/YimMenuV2` | [CLAUDE.md](https://github.com/d3vn10/YimMenuV2/blob/enhanced/CLAUDE.md) |

## Coverage notes

### Strong conversation + source context

- **CodeImage:** saved work specifically covers manual syntax category coloring, Monoid fonts and Windows Electron packaging. The current remote `main` contains category range model/decoration/persistence code. The previously mentioned `no-language` and `manual-syntax-categories` branch names were not present as remote branches during the review; check the local working tree for unpushed changes.
- **skate-fingerprinter:** the repository already had a detailed README and NEW_CHAT instructions. The additional handoff records the previously established Ghidra/BinExport work and the requirement for behavioral verification.
- **ReSkatePlus:** existing `AGENTS.md` and `STRUCTURE.md` remain authoritative. The new context file records the user's fork/integration intentions and which plans must not be mistaken for implemented features.
- **2010 Rust Rewrite Mashup:** the handoff reinforces existing AGENT/CONTEXT conventions. In particular, the ignored `context/` work journal must stay ignored and other agents' `context/mrs/*` areas must not be touched.

### Primarily source-derived handoffs

For **ReSkate Studio+**, **ReSkate Music Packer**, **The Swarm**, **Steam Game Idler Plus**, and **YimMenuV2**, the handoffs document the current repository structure, build entry points, tests and boundaries visible in source. Where prior project-specific conversation was sparse, that is explicitly stated rather than inventing a roadmap.

YimMenuV2's own contribution guide says AI-generated code is not accepted. Its handoff respects that constraint and warns that the saved arm-wrestling script analysis is not proven to be part of this repository.

## Primase note

The local Primase working tree previously used at `C:\Users\devan\source\repos\primase` was not available as a connected GitHub repository in this session. Its ReSkate/Frostbite extraction context is documented in [18-primase-and-asset-extraction.md](18-primase-and-asset-extraction.md) within this repository. No changes were made to the unavailable local Primase checkout.

## Recommended use

Start Claude Code from the target repository root. The repository-level `CLAUDE.md` is intended to be picked up as the project handoff. Also read the handoff's linked README, build instructions and any existing `AGENTS.md` / `CONTEXT.md` files; the handoff does not override project-native instructions.

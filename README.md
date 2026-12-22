> [!IMPORTANT]
> **This entire project is vibe-coded with AI assistance.** The code is built iteratively through prompting, testing, debugging and refinement rather than through a traditional from-scratch coding workflow.


<p align="center"><img src="packaging/deckhand.png" width="128" alt="Deckhand logo"></p>

# Deckhand

A gamepad-first companion for [RomM](https://romm.app) on the Steam Deck: browse your library from
the couch, download games, play them through [RetroDECK](https://retrodeck.net), and keep your saves
in sync.

![Home](screenshots/home.jpg)

<p>
  <img src="screenshots/library.jpg" width="49%" alt="Library">
  <img src="screenshots/game.jpg" width="49%" alt="A game's page">
</p>

## Features

- Pair by QR code, no keyboard needed
- Every system and RomM collection as a cover grid, and search across them all
- One cover for a game however many versions RomM has of it, with the one you want in front
- Help with what to play next: a random game, RomM's picks for you, and games like the one you're looking at
- Downloads to any drive, with multi-disc games, BIOS, updates and DLC taken care of
- Translations and hacks as versions of the game, each with its own saves
- Play through RetroDECK, or an emulator of your own for each system
- Saves and save states synced both ways through [argosy-sigil](https://github.com/rommapp/argosy-sigil), as playthroughs you start and switch between
- Add games to Steam; games started from ES-DE sync too
- Made for a gamepad, and updates itself

## Save sync

| Platform | Emulator | What syncs |
|---|---|---|
| Everything RetroArch runs | RetroArch, any core | ✅ Saves and save states, memory cards and backup RAM included |
| PlayStation 2 | PCSX2 | ✅ The game's saves off a folder or file memory card, save states |
| PSP | PPSSPP | ✅ Save folders, save states |
| PlayStation | DuckStation | ✅ Memory cards, save states |
| PlayStation 3 | RPCS3 | ✅ Save folders |
| PS Vita | Vita3K | ✅ Save folders |
| GameCube | Dolphin | ✅ Memory card saves, save states |
| Wii | Dolphin | ✅ Saves, save states |
| Wii U | Cemu | ✅ Saves |
| 3DS | Azahar | ✅ Saves and extra data |
| Switch | Ryubing, Eden | ✅ Saves, each user's and the ones the console shares, which move between the two |
| Xbox, Xbox 360 | — | ❌ Not synced yet |

For Switch, pick Eden or Ryubing in Settings ▸ Playing ▸ *Emulator for each system*. Keys and
firmware uploaded to RomM's Switch platform are put in place for it.

For PlayStation 2, keep PCSX2 to one memory card, in slot 1, with slot 2 ejected. A folder card is
the recommended setup. A game with saves on both inserted cards isn't synced since there's no
telling which copy is current. To move from a file card, convert it in PCSX2 (Settings ▸ Memory
Cards) and put the new card in slot 1.

## Translations and hacks

Put one in a `translation` or `hack` folder inside the game's own folder on RomM, and the game's page
offers it as another version, to download and play beside the original. A patch file kept with the
game (IPS, BPS, xdelta and the like) works too: RomM applies it on the way down, when the game is a
single file it can patch.

Each version has playthroughs of its own. Where an emulator keeps saves by the game's serial, so that
a hack and its original share one place, Deckhand swaps them as you start either one. It has some
limits:

- A game started without Deckhand or its ES-DE sync finds the saves of the version played last.
- On a memory card that several games share, a hack with no saves of its own yet starts from the
  original's.
- A hack's save states in an emulator outside RetroArch stay on the device.

## Getting started

Download the AppImage from [Releases](https://github.com/mathmahan/deckhand/releases) and run it. You
need a [RomM](https://docs.romm.app) server: 5.3 or later for QR pairing, 5.5 or later for save
sync, where a game's saves are a playthrough's. Deckhand offers to install RetroDECK when it isn't
there.

## Building

```sh
git submodule update --init --recursive   # argosy-sigil: needs CMake and a C compiler
cargo run -- --fixtures=60                # made-up games, no server needed
cargo test
packaging/build-appimage.sh
```

## License

MIT — see [LICENSE](LICENSE); releases up to and including 0.9.4 stay under GPL-3.0. DM Sans and
Space Grotesk are under the SIL OFL 1.1 ([DM Sans](fonts/OFL.txt),
[Space Grotesk](fonts/OFL-SpaceGrotesk.txt)), the Lucide icons under ISC, and bundled game data is
credited in [ATTRIBUTIONS.md](ATTRIBUTIONS.md).

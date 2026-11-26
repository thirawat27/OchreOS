# doomgeneric in Ochre

This directory holds the C sources of [doomgeneric](https://github.com/ozkl/doomgeneric)
(commit e257a09527062bfb986b6e5e0780839b6cbd5b71), a portable version of
id Software's DOOM based on Chocolate Doom. They are licensed under the
**GNU General Public License, version 2** (see `LICENSE`).

Only the platform-independent sources are kept in `src/`. The platform
back ends (SDL, X11, Win32, Allegro, ...), the makefiles and project files
were removed. The Ochre back end (window, input, timing) and the small C
library DOOM runs on live in `apps/doom/`.

## Licensing

DOOM is shipped as a **separate program** (`/sys/apps/doom`). Its binary
combines these GPL sources with Ochre's runtime and is therefore distributed
under the GPL-2.0; `apps/doom` is marked `GPL-2.0-only` accordingly. Nothing
else in Ochre links against this code, and the rest of Ochre stays under the
MIT license.

No game data is included. DOOM needs an IWAD such as `doom1.wad` (the
shareware episode) or `freedoom1.wad` / `freedoom2.wad` from
<https://freedoom.github.io>. WAD files must never be committed to this
repository; `cargo xtask` can copy one onto the data disk (see
`OCHRE_DOOM_WAD`).

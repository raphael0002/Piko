# Third-party notices

Piko's dock genie (`src/dock/flight.rs`), its full-size window peek (`src/dock/preview.rs`),
apps' progress bars on dock icons (`src/dock/taskband.rs`) and its Alt+Tab reveal are adapted from Muelle (https://github.com/crafter-station/Muelle,
commit c7ab0b7), used under the MIT License, and the menu bar (`src/menubar.rs`) takes ideas
from Muelle's:

```
MIT License

Copyright (c) 2026 Muelle contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Rust crates

`piko.exe` is built with open-source Rust crates used under the MIT, Apache 2.0, ISC,
BSD 3-Clause and Unicode v3 licences. Their copyright notices and licence texts are in
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), which Piko also shows under
Settings ▸ About ▸ Open-source licences.

## Android companion

The companion app (`companion/android`) is built with:

- AndroidX (Activity, Core, Lifecycle) and Jetpack Compose with Material 3, Copyright The Android
  Open Source Project, used under the Apache License 2.0
  (https://www.apache.org/licenses/LICENSE-2.0; full text in THIRD_PARTY_LICENSES.md).
- Google Play services code scanner and the Play Install Referrer library, Copyright Google LLC,
  used under the Android Software Development Kit License Agreement
  (https://developer.android.com/studio/terms).

## Protocol references

Quick Share message layouts follow the protocol buffer definitions Google publishes in Chromium
and google/nearby (https://github.com/google/nearby, Apache License 2.0); the protocol notes come
from NearDrop (https://github.com/grishka/NearDrop, Unlicense). Piko's implementation is its own:
no code from those projects is included.

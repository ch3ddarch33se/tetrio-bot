# The work of others in this project

`LICENSE` covers what was made for this project. What is listed here comes from others and stays under their terms.

## triangle.js

By halp, https://github.com/halp1/triangle. The rules in `crates/engine` were ported from it and corrected where TETR.IO
differs, its kick tables are in `crates/engine/src/kicks_data.rs`, and its results are the expected values in
`crates/engine/tests/golden`. The zip file in `development/` holds it unchanged, together with the packages it needs and
their licenses. Its license:

> Copyright (c) 2025 halp
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
> documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
> rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
> persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
> Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
> WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
> COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
> OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Rust packages

The built web page (`arena/tb.wasm`, also part of the Firefox extension) contains compiled code of Rust's standard
library, serde, serde_core, serde_json and itoa (each MIT or Apache-2.0), zmij (MIT) and memchr (MIT, Copyright (c) 2015
Andrew Gallant). The text of the MIT License is the one above.

## TETR.IO

TETR.IO, https://tetr.io, is a game by osk. This project is not connected with it, nor approved by it. The rule values
and the short quotations of code in comments (`src: TETR.IO client`) come from the game's own client and are not covered
by `LICENSE`.

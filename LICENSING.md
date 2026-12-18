# Licensing Guide for pleamar-dfr

Before publishing `pleamar-dfr` to GitHub, we need to choose a license that is compatible with upstream dependencies and matches your goals as the author.

---

## 1. Upstream Ecosystem Licenses

| Project | License | Impact on `pleamar-dfr` |
| :--- | :--- | :--- |
| **`k4ditano/pleamar`** | **BSD 3-Clause** | Permissive. Allows use, modification, and redistribution with attribution and no endorsement clause. |
| **`AsahiLinux/tiny-dfr`** | **MIT** (code) + **Apache-2.0** (assets) | Permissive. Good reference for Rust Touch Bar daemon conventions (do not copy code blindly without respecting MIT notice). |
| **Rust Crates (`wgpu`, `drm`, `input`, `evdev`)** | Mostly **MIT / Apache-2.0** | Permissive; compatible with BSD-3-Clause, MIT, Apache-2.0, and GPLv3. |

---

## 2. Recommended License Options

### Option 1: **BSD 3-Clause** *(Closest match to Pleamar)*
- **Why choose it:** Identical license to `k4ditano/pleamar`. If you ever extract, adapt, or upstream renderer/parser modules between `pleamar` and `pleamar-dfr`, there is zero license friction.
- **Trade-off:** Permissive—companies or forks can incorporate your code into closed-source projects as long as they keep your copyright and disclaimer.

### Option 2: **MIT OR Apache-2.0** *(Standard Rust Ecosystem Dual-License)*
- **Why choose it:** The de facto standard for Rust libraries and CLI tools (`cargo` ecosystem). Apache-2.0 also includes an explicit **patent grant** (which BSD-3-Clause and plain MIT lack), while `OR MIT` keeps it maximally compatible.
- **Trade-off:** Permissive (like BSD-3-Clause). If you vendor/copy any code directly from `k4ditano/pleamar`, you still retain Pleamar's BSD-3-Clause header/notice on those files.

### Option 3: **GPL-3.0-or-later** *(Strong Copyleft)*
- **Why choose it:** Ensures that anyone who distributes modified versions of `pleamar-dfr` (for example, a commercial distro or fork) must also release their source code under GPL-3.0-or-later.
- **Compatibility:** GPL-3.0-or-later is compatible with BSD-3-Clause, MIT, and Apache-2.0 dependencies *coming into* your binary/repo.
- **Trade-off:** Upstream `k4ditano/pleamar` (BSD-3-Clause) cannot copy your GPLv3 code back into `pleamar` unless you dual-license or explicitly contribute patches under BSD-3-Clause.

---

> **Selected License:** `GPL-3.0-or-later` (see [LICENSE](LICENSE) and [NOTICE](NOTICE)).

## 3. Summary Recommendation

- Pick **BSD 3-Clause** if you want seamless two-way code sharing with `k4ditano/pleamar`.
- Pick **MIT OR Apache-2.0** if you want standard Rust ecosystem ergonomics + patent protection.
- Pick **GPL-3.0-or-later** if preventing closed-source forks is your top priority.

> **Note:** Whichever license you pick, check any icon packs or fonts bundled with the default Kado Touch Bar theme (for example, Material icons are Apache-2.0, Nerd Fonts / SIL OFL fonts have their own terms) and document third-party asset licenses in `NOTICE` / `README.md`.

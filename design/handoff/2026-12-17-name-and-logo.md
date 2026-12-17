# Handoff: name and logo proposals (2026-12-17)

Model: Gemini 4 Neon (High) via agy, headless, sandboxed; logos generated with its image tool (Nano Banana). Inputs came from the legal and launch research (Apple/Rust trademark limits, privacy-not-bypass positioning).
First run stopped because the agent asked for a shell command; rerun with an instruction to use only file-writing and image tools.

## Request

You are the DESIGNER for an open-source desktop web browser project. Save every file you create in the current directory only. Do not touch any other directory.

## The project (current working name "safarust", MUST be replaced)
- A web browser engine written entirely in Rust, from scratch (own HTML DOM, CSS cascade/layout, JavaScript via the boa engine), with a native Windows 11 shell (Direct2D/DirectWrite, compact tab bar where the active tab doubles as the address field, Light and Dark mode).
- Its distinctive feature is a privacy and network-resilience layer: encrypted DNS (DNS-over-HTTPS/TLS), Encrypted Client Hello, automatic connection fallback when a connection is interfered with, user-configured proxies, and a "shield" popover that shows how each page was reached (which DNS, whether ECH was used, which fallback step worked).
- License MIT/Apache-2.0. Developer is based in Turkey; audience is international (Rust developers, privacy-minded users) plus Turkish users.

## Hard constraints from our legal and launch research
1. Apple trademark rules forbid any variation, takeoff or abbreviation of "Safari" or "WebKit" in a product name. So NO names containing or evoking "safa", "safari", "kit", "webkit", "apple", "compass", "Sa-" puns on Safari, and NO compass/needle/safari imagery. No macOS traffic-light buttons in visuals.
2. The Rust logo and the "R" gear are trademarks of the Rust Foundation: do not use the gear, the crab "Ferris" mascot as a logo, or "Rust" as the first word of the product name. A subtle nod (e.g. oxide/iron/rust-orange hue) is fine.
3. Positioning must be privacy, security and open standards ("encrypted DNS, ECH, resilient connections"). Do NOT position it as a tool to bypass a specific country's bans; avoid names meaning "uncensored", "unblock", "bypass", "jailbreak", "freedom tunnel" etc.
4. Must be easy to say and spell in both English and Turkish, ideally 1 word, 4-9 letters, with no negative meaning in Turkish or English slang. Prefer names likely to be free as a GitHub org, a crates.io crate and a .dev/.org domain (you cannot check; just avoid famous existing software/companies, and flag any name you suspect is taken).
5. Visual rules of the app: semantic system colors only, the system font (Segoe UI Variable) not embedded, 8pt grid, Light and Dark from day one. The logo must work as a 16x16 taskbar/tab icon, a 256x256 app icon, monochrome, and on both light and dark backgrounds.

## Deliverables
A. `brand.md` (English) containing:
   - 12 name candidates in a table: name, meaning/origin, how it reads in Turkish, risks (possible trademark/existing project collisions, slang), score 1-10.
   - Your top 3 with a short rationale each, and one tagline per name (e.g. "A Rust browser engine that ...").
   - A visual identity direction for the top pick: logo concept, shape language, a color concept described as roles (accent/background/foreground) plus suggested hex values ONLY for the logo artwork itself (the app UI keeps using system colors), and how the shield concept relates to the logo without looking like an antivirus product.
B. Logo concepts generated with your image generation tool (Nano Banana): at least 3 distinct concepts for the top-1 name and 1 concept each for names #2 and #3. Flat vector style, simple geometry, no text inside the icon mark (a separate wordmark variant is fine), square 1024x1024, transparent or plain background. Save them as PNG files named `logo-<name>-<n>.png` in the current directory, and list them in brand.md with one line describing each.
If image generation is not available to you, say so clearly in brand.md and instead write precise prompts I can run elsewhere, plus a simple SVG version of the top concept saved as `logo-<name>.svg`.
End your reply with a short summary of what you produced.


IMPORTANT: Do not run any shell/terminal commands (they are not permitted in this headless session). Use only your file-writing tool and your image generation tool. If saving a generated image requires a shell command, instead keep the generated image wherever your image tool puts it and list its path in brand.md.

## Response (summary)

I have started generating the 5 flat-vector logo concepts (3 for **Sinter**, 1 for **Pelta**, and 1 for **Solen**). Once they finish rendering, I will inspect them and write `brand.md` with the complete naming analysis, visual identity direction, and asset index.
Waiting for the remaining 4 logo concepts to finish rendering before inspecting them and writing `brand.md`.
Sinter concepts #1 and #2 are rendered and verified. Waiting on Sinter #3, Pelta #1, and Solen #1.
Pelta concept #1 is rendered and verified. Waiting on Sinter #3 and Solen #1.
Regenerating Sinter concept #3 ("Keystone Portal") so it reads purely as an architectural browser mark without looking like the letter "Z". Once ready, I will inspect it and finalize `brand.md`.
### Summary of Deliverables

1. **Brand & Naming Document — [brand.md](brand.md)**
   - **12 evaluated name candidates** in a structured comparison table (origin/meaning, Turkish pronunciation, collision/slang risks, and 1–10 scores), strictly free of Apple/Safari/WebKit/compass, Rust Foundation trademark, and censorship-bypass baggage.
   - **Top 3 recommendations with rationales and taglines:**
     1. **Sinter** *(9/10, Recommended)* — *"A Rust browser engine that fuses speed, open standards, and resilient connections."*
     2. **Pelta** *(8/10)* — *"A Rust browser engine built for quiet privacy and resilient connections."*
     3. **Solen** *(8/10)* — *"A Rust browser engine that keeps your path to the web encrypted and clear."*
   - **Visual identity direction for Sinter:** 8pt-grid chamfered geometry, 16×16 / 256×256 / monochrome / Light & Dark scaling rules, role-based logo-only hex palette (keeping Windows 11 semantic system colors and OS Segoe UI Variable inside the app UI), and a **Connection Seal** popover design derived from the logo's chamfered octagon without antivirus clichés.

2. **Transparent Vector Starter — [logo-sinter.svg](logo-sinter.svg)**
   - 256×256 8pt-aligned transparent SVG implementation of the primary **Sinter — Fused Aperture** concept, ready for `.ico`/PNG export and single-color monochrome use.

3. **5 Flat-Vector Logo Concepts (Nano Banana)**
   *(Kept at the image tool's native `.jpg` output paths in the session artifact directory per the no-shell-command requirement, and indexed with descriptions in [brand.md](brand.md)):*
   - **Sinter #1 (Fused Aperture):** [logo_sinter_1_1797459143278.jpg](logo_sinter_1_1797459143278.jpg)
   - **Sinter #2 (Layered Mineral Seal):** [logo_sinter_2_1797459143289.jpg](logo_sinter_2_1797459143289.jpg)
   - **Sinter #3 (Keystone Portal):** [logo_sinter_3_keystone_1797459248868.jpg](logo_sinter_3_keystone_1797459248868.jpg)
   - **Pelta #1 (Anatolian Crescent Arch):** [logo_pelta_1_final_1797459178210.jpg](logo_pelta_1_final_1797459178210.jpg)
   - **Solen #1 (Shielded Conduit):** [logo_solen_1_v3_1797459196906.jpg](logo_solen_1_v3_1797459196906.jpg)

Full proposal: `design/brand-proposals/brand.md`; logos: `design/brand-proposals/logo-*.jpg`, `logo-sinter.svg`.

## Claude Code notes

- "sinter" is also the name of a Python package in Google's Stim quantum-error-correction ecosystem; Gemini flagged this.

## Decision (2026-12-17)

The owner picked **Sinter**. Availability check: the `sinter` crate on crates.io and the `sinter` GitHub account are taken; `sinter-*` crate names and the `sinter-browser` GitHub account were free. The workspace was renamed: crates `sinter-*`, binary `sinter`, environment variable `SINTER_PROXY`. Suggested repository name: `sinter-browser`. A trademark search has not been done.

# Chromia Dual Licensing (GNU AGPL v3.0 & Commercial / OEM License)

**Chromia** (`https://github.com/tiwe0/Chromia`) is available under a **dual-licensing model**:

1. **Open Source License — GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)**
2. **Commercial / OEM License**

You may choose whichever license best fits your use case.

---

## 1. Open Source License (`AGPL-3.0-or-later`)

Chromia is freely available under the **GNU Affero General Public License, Version 3.0 or later** — see the full license text in [`LICENSE`](LICENSE).

The `AGPL-3.0-or-later` license is well-suited for:

- Open-source projects released under compatible AGPL terms
- Academic, archival, accessibility, and security research
- Personal, educational, and non-distributed evaluation use
- Network and cloud deployments that comply with all GNU AGPL v3.0 obligations (including Section 13 remote network interaction source-disclosure requirements)

---

## 2. Commercial / OEM License

If you want to embed, bundle, modify, or operate Chromia in a proprietary product or hosted service **without** GNU AGPL v3.0 copyleft or Section 13 network source-disclosure obligations, a **Commercial / OEM License** is required.

Common scenarios requiring a Commercial / OEM License include:

- **Browser-as-a-Service (BaaS) & Cloud Browser Platforms**: Offering Chromia (including `chromia`, `chromia-manager`, `chromia-mcp`, or SDK bindings) as a hosted service or cloud infrastructure product
- **Proprietary SaaS & Commercial AI Agent Platforms**: Embedding Chromia inside closed-source AI agent runtimes, workflow automation platforms, or commercial web data / scraping services
- **Closed-Source Enterprise & OEM Distributions**: Bundling Chromia into proprietary desktop, server, appliance, or enterprise software products without releasing derivative source code under AGPL-3.0

A Commercial / OEM License removes the copyleft and source-disclosure requirements of `AGPL-3.0-or-later` and can include tailored distribution terms, enterprise support, and SLA options.

### Commercial Licensing Inquiries

To request commercial or OEM licensing terms, pricing, or custom distribution agreements:

- **Repository**: [https://github.com/tiwe0/Chromia](https://github.com/tiwe0/Chromia) (commercial licensing inquiry via repository issues/discussions or maintainer contact)
- **Email**: [contact@ivory.cafe](mailto:contact@ivory.cafe)

---

## 3. Clean Permissive Third-Party Dependency Tree

All third-party crate dependencies in Chromia are mechanically restricted to permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CDLA-Permissive-2.0) via [`deny.toml`](deny.toml), with zero third-party GPL, LGPL, or AGPL dependencies (only two explicitly cited file-scope MPL-2.0 exceptions: unmodified transitive `cooked-waker` and the optional, default-off `adblock` crate behind `--features blocker`). This keeps commercial and OEM dual-licensing legally clean.

---

## 4. Upstream Attribution (`browser_oxide`)

Chromia builds upon and extends upstream components originating from [`yfedoseev/browser_oxide`](https://github.com/yfedoseev/browser_oxide). Those upstream components remain licensed under their original **MIT** and **Apache-2.0** licenses, with all original copyright and license notices preserved verbatim in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

# Vendored Mermaid 11.4.1

The Documents view (`ui/docs-reader.js`) draws the Mermaid diagrams of Markdown documents with
[Mermaid](https://mermaid.js.org) 11.4.1 (MIT, see `LICENSE`), pinned to this version. The
binary includes `mermaid.min.js` (`include_str!` in `src/ui.rs`) and serves it at
`/docs-sandbox/mermaid.min.js`, only to the documents sandbox: an opaque origin with no network
(`crate::docs::DOCS_CSP`). The page itself never loads it.

The reader runs it with `securityLevel: "strict"` (labels sanitized, no click handlers, no HTML
in labels), `startOnLoad: false` and `htmlLabels: false`, and sanitizes the SVG it returns again
before showing it.

## Updating it

1. `npm pack mermaid@11.4.1` (or the new version), then unpack the tarball.
2. Copy `package/dist/mermaid.min.js` over `mermaid.min.js` here, unchanged, and
   `package/LICENSE` over `LICENSE`.
3. Write the file's SHA-256 below, and the version in this file's title and in README.md.
4. Open a design package in the Documents view and check a flowchart, a sequence, class, ER,
   state and C4 diagram and a use case diagram in both themes.

The bundle includes code under its own licenses (DOMPurify: Apache-2.0 or MPL-2.0; d3: ISC;
dagre-d3-es, khroma, lodash-es, cytoscape, KaTeX: MIT); their notices are kept in the bundle's
comments.

## In this tree

`mermaid.min.js` here is a placeholder until step 2 is done: this change was made without
network access, so the bundle couldn't be fetched. With the placeholder, the Documents view
works and each diagram shows its Mermaid source with the note that this build has no Mermaid.

SHA-256 of `mermaid.min.js`: (to be written with step 3)

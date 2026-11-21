# PDF preview search and text selection

Preserve the fork's PDF preview while merging upstream main. Replace Hayro with
PDFium through pdfium-render, bundling a pinned native library with installed
builds. Keep all parsing and rendering off the foreground thread and preserve
bounded raster caching, remote file loading, reload, page navigation, zoom, and
internal links.

Provide Ctrl/Cmd+F document search, highlighted matches, a match count, next and
previous navigation, and Escape to close. Provide mouse drag selection across
pages and Ctrl/Cmd+C to copy Unicode text. Selection and highlights use page
coordinates so zoom and scrolling preserve their alignment. Reload clears stale
search/selection data. Scanned PDFs without text remain viewable without OCR.

Approaches considered: extending Hayro would preserve a pure Rust renderer but
require more text interpretation logic; replacing it with PDFium provides text
and rendering in one backend. The user selected replacement and approved the
recommendation to bundle PDFium. Use a pinned library download in build/install
scripts, verify its checksum, and report missing libraries through the UI.

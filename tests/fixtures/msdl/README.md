# Microsoft software-download API fixtures

Responses from `https://www.microsoft.com/software-download-connector/api/`,
used by the parsing tests in `src/download.rs`.

| File | Source |
|---|---|
| `page-windows11-trimmed.html` | Real: edition `<select>` and the first hash-table rows of the windows11 page, 2026-12-03 |
| `skus-win11-x64.json` | Real `getskuinformationbyproductedition` (edition 3813), trimmed to 5 SKUs |
| `skus-win11-arm64.json` | Real, edition 3816, trimmed to 2 SKUs |
| `skus-win10-x64.json` | Real, edition 2618 (Windows 10 22H2), trimmed to 2 SKUs |
| `error-unsupported-product.json` | Real response for an unknown edition ID |
| `error-sentinel-reject.json` | Real `GetProductDownloadLinksBySku` response from a client Microsoft refused |
| `links-unverified-shape.json` | **Not captured live.** Microsoft rejected every links request from the capture host, so this follows the publicly documented shape (`ProductDownloadOptions[].Uri`, `DownloadType` 0 = 32-bit, 1 = x64, 2 = Arm64). The URL and token are placeholders. Replace it with a real, token-scrubbed response when one is available. |

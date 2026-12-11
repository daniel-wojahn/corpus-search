# Corpus Search

Search Tibetan texts and secondary literature in the same Mac app. Enter a phrase in Tibetan Unicode or Wylie, open a hit at its highlighted page, or use the concordance to compare passages across sources.

## Download the Mac app

You only need **Corpus Search.app** to search your folders. The app comes with its own Java and Python runtimes.

1. Download **Corpus-Search-macOS-arm64.zip** from [Releases](https://github.com/daniel-wojahn/corpus-search/releases).
2. Double-click the ZIP in Finder. Drag **Corpus Search.app** into **Applications**, then open it.
3. Choose **Manage folders**, add one or more folders, and click **Save and index**.

Use a Mac with Apple silicon and macOS 14.5 or later. This preview build uses an ad-hoc signature. See [Apple’s first-launch instructions](https://support.apple.com/en-us/102445) if macOS asks you to verify the app.

## Search and lookup

- Search PDFs, plain text, EPUBs, Word documents, and Excel workbooks. Use **Exact** for a particular spelling and **Flexible** for broader matches.
- Switch to **Concordance** to sort hits by their left or right context. Open a row to read it in the source.
- Click **Steinert** or **BDRC e-texts** beside a match. To use Steinert offline, follow the [dictionary setup instructions](rust/README.md#build-from-source).

Your library index and Apple Vision OCR run on your Mac. When you use BDRC lookup, you send BDRC the term you looked up. To OCR Tibetan scans with Yigdzin, connect your own Modal workspace and review the files and billing workspace before you approve an upload.

## Build from source

Use an Apple Silicon Mac with Rust, Maven, Apple’s command-line tools, and an arm64 JDK 21 or newer such as Temurin. Set `JAVA_HOME` to that JDK and run `./rust/build-mac.sh` from the repository root. Find the app at `rust/dist/Corpus Search.app`.

For more on indexing, OCR and the offline dictionary, see the [app guide](rust/README.md).

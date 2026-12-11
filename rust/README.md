# Corpus Search

Open **dist/Corpus Search.app** on an Apple Silicon Mac and choose **Manage folders** to add your source folders. Corpus Search classifies the files in each new folder individually.

The app checks each document's extracted text, including a companion TXT when present. Predominantly Tibetan Unicode goes into Tibetan texts. Other files go into Secondary literature by default. Choose **Classify as** in the preview to override an individual file, including Wylie transcriptions. The override is saved and refreshes the index.

Choose **Save and index** to add folders. **Remove** applies to a saved folder immediately and refreshes the index. Corpus Search checks for added, modified, moved, or deleted files while it is open. If a folder becomes unavailable, its files drop out of search and return when the folder is back. Use **Manage folders → Save and index** to retry files that could not be read.

At launch, the sidebar reports the number of registered folders and source files, plus any additions and removals since the last saved inventory. Corpus Search extracts new or changed files and removes stale entries from the index. The first launch with an older index reuses saved text when it can verify the source and establishes per-file records. Folder scans skip Word lock files, macOS app bundles, Ruby’s `vendor/bundle` directory, and Cargo and Maven build output.

- **All collections** searches both indexes together. **Documents** shows ranked literature results and hit counts. **Concordance** shows one row per occurrence, with right-context sorting by default and a left-context option. Each row opens the source at that occurrence.
- Press **⌘K** to focus the active search field and select your query.
- Type Wylie or Tibetan Unicode directly. **Flexible** is the default and uses the BDRC analyzer to match normalized Tibetan forms. **Exact** looks for the same spelling at word boundaries in either script. Include an attached ending in the query when you want to find it. The preview always displays the source spelling.
- Secondary literature PDFs with text layers open directly in the native Mac PDF viewer as continuous, scrollable documents. The preview jumps to the highlighted occurrence, and you can scroll through every page. Use the arrows or press **Enter** while reading to move between hits. The last hit wraps back to the first.
- Word results open as formatted, scrollable previews. Use the occurrence controls to move between highlighted matches or open **Passages** to see the indexed text.
- A PDF and its same-name TXT count as one file. Embedded text takes precedence on each page. A sidecar with `---Page N---` markers supplies text for pages without embedded text and shows the OCR text to the right of the scan. Use **Edit OCR TXT** to open the companion file in your default text editor. Saved edits refresh the open OCR page, and the highlight follows after reindexing. **Show OCR TXT** reveals the file in Finder. Out-of-range markers appear under **Manage folders**. A plain sidecar provides a text preview for a PDF without embedded text.
- If a PDF page or companion OCR page changes after it was indexed, refresh the index from **Manage folders** before opening its saved matches.
- Click **Steinert** or **BDRC e-texts** to look up the highlighted match beside the source. Select other text in the preview to look that up instead. **Match text** shows a selectable excerpt in the continuous PDF viewer. **Dictionary** shows Tibetan headwords alongside Wylie. **Smart** lookup finds whole-syllable continuations and can shorten a pasted phrase to the longest matching headword at its start.
- Unsearchable PDFs and extraction failures appear in **Manage folders**.

The app reads PDF, TXT, EPUB, DOC, DOCX, XLS, and XLSX. Rust and Tantivy run the local index and search. A bundled Java helper runs the BDRC analyzer and the existing file extractors. Library search runs locally. The BDRC lookup sends the selected phrase to BDRC.

## OCR scanned PDFs

Under **Manage folders → Needs OCR**, click **Apple Vision** beside a PDF or check Tibetan scans and use **Review for Yigdzin**.

- **Apple Vision · this Mac** processes Chinese, Japanese, Korean, and European languages locally. Choose a language when you know it or use automatic detection.
- **Yigdzin Tibetan OCR · Modal** transcribes Tibetan scans and saves a page-marked companion TXT beside the PDF.

Use **Manage folders → Modal sign-in** to connect your own workspace. Corpus Search includes its own Python runtime and Modal client. The review lists the PDFs, page count, and verified billing workspace. After upload approval, Corpus Search runs up to two PDFs at a time while you search or use the dictionary. Open **OCR jobs** to see each file’s progress or failure. Keep the app open until the batch finishes and the index refreshes.

Apple Vision adds an invisible text layer to a searchable copy in Corpus Search’s app data. The original scan stays intact. The native PDF preview uses the copy to show highlights over the scanned page.

## Build from source

On an Apple Silicon Mac with Rust, a JDK 21 or newer, Maven, and Apple’s command-line tools, run `./build-mac.sh` from this folder. It builds and tests the helper and Rust code, then packages the app with its own Java and Python runtimes. The first build downloads Python and the Modal client. The interface and Modal OCR require macOS 14.5 or later.

To build or refresh your local Steinert index, pass the upstream
`_input/dictionaries/public` folder to `python3 tools/import-steinert.py`.
The importer stores the database in the Corpus Search application support folder.
The app bundle and source tree use the separately installed local dictionary data.

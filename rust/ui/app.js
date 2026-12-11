const $ = id => document.getElementById(id);
const query = $("query");
const scopes = [...document.querySelectorAll("[data-scope]")];
const native = window.webkit?.messageHandlers;
const groups = [
  ["literature", "Secondary literature"],
  ["project", "Tibetan texts"],
];
let currentScope = "all";
let resultsView = "documents";
let contextSide = "after";
const resultViews = [...document.querySelectorAll("[data-results-view]")];
const contextControls = [...document.querySelectorAll("[data-context]")];
const contextSegmenter = new Intl.Segmenter(undefined, { granularity: "word" });
const contextCollator = new Intl.Collator(["bo", "en"], { sensitivity: "base", numeric: true });
let result = { literature: [], project: [] };
let selected = null;
let matchIndex = 0;
let matchMode = "flexible";
let previewRequest;
let imageUrl;
let lookupRequest;
let lookupTerm = "";
let dictionaryRequest;
let dictionaryDebounce;
let nativePdfRequest = null;
let nativePreviewChannel = null;
let nativePdfSequence = 0;
let nativePdfSelection = "";
let nativePdfFramePending = false;
let library = null;
let request;
let debounce;
let pendingIndex = null;
let statusRequest;
let indexTimer;
let folderSaving = false;
let ocrTargets = null;
let ocrMode = null;
const selectedOcrFiles = new Set();
let ocrApproval = null;
let ocrTimer;
let ocrState = null;
let ocrStatusSequence = 0;
let visibleOcrPage = null;
let searchMessage = "";
let attempted = false;
let rowLimits = { literature: 32, project: 32 };

function el(tag, value = "", className) {
  const node = document.createElement(tag);
  node.textContent = value;
  if (className) node.className = className;
  return node;
}

async function api(url, options) {
  const response = await fetch(url, options);
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || "The local request failed.");
  return data;
}

const tibetan = text => /[\u0f00-\u0fff]/u.test(text);
const pdf = doc => /\.pdf$/i.test(doc.path);
const word = doc => Boolean(doc && native?.wordPreview && /\.docx?$/i.test(doc.path));
const countLabel = n => n.toLocaleString() + (n === 1 ? " hit" : " hits");

async function search(preserveOcr = false) {
  clearTimeout(debounce);
  request?.abort();
  const raw = query.value;
  attempted = Boolean(raw.trim());
  rowLimits = { literature: 32, project: 32 };
  if (!attempted) {
    result = { literature: [], project: [] };
    searchMessage = "";
    if (resultsView === "concordance") closeConcordanceSource();
    renderResults();
    return;
  }
  const controller = new AbortController();
  request = controller;
  searchMessage = "Searching…";
  $("result-summary").textContent = searchMessage;
  const args = new URLSearchParams({
    q: raw,
    mode: matchMode,
  });
  try {
    const found = await api("api/search?" + args, { signal: controller.signal });
    if (controller.signal.aborted) return;
    result = found;
    searchMessage = "";
  } catch (error) {
    if (controller.signal.aborted) return;
    result = { literature: [], project: [] };
    searchMessage = error.message;
  }
  if (resultsView === "concordance" && preserveOcr !== true) closeConcordanceSource();
  renderResults(preserveOcr);
}

function renderResults(preserveOcr = false) {
  const active = groups.filter(([key]) => currentScope === "all" || currentScope === key);
  const documents = active.flatMap(([key]) => result[key]);
  const concordance = resultsView === "concordance";
  document.querySelector(".workspace").classList.toggle("concordance-view", concordance);
  $("results-title").textContent = concordance ? "Concordance" : attempted ? "Search results" : "Search your library";
  $("concordance").hidden = !concordance;
  $("results").hidden = concordance;
  $("concordance-back").hidden = !concordance;
  $("sort-control").hidden = concordance || !active.some(([key]) => key === "literature") || !result.literature.length;
  const retained = preserveOcr === true && retainOcrPage(documents);
  if (concordance) {
    if (preserveOcr === true && !retained) closeConcordanceSource();
    renderConcordance(documents);
    return;
  }
  $("preview").hidden = false;
  $("result-summary").textContent = searchMessage || (attempted
    ? documents.length.toLocaleString() + (documents.length === 1 ? " matching document" : " matching documents")
    : "Search both collections or choose one in the sidebar.");
  if (!retained) selected = documents.find(doc => doc.path === selected?.path) || documents[0] || null;

  const container = $("results");
  container.replaceChildren();
  if (!documents.length && !attempted && library && !library.folders.length) {
    const hint = el("div", "", "empty");
    hint.append(el("p", "Add your secondary literature and Tibetan text folders to get started."));
    const button = el("button", "Choose folders", "outline more");
    button.addEventListener("click", manageFolders);
    hint.append(button);
    container.append(hint);
  }
  for (const [key, title] of active) {
    const docs = [...result[key]];
    if (!docs.length) continue;
    if (key === "literature" && $("sort").value === "count") docs.sort((a, b) => b.hits.length - a.hits.length);
    const max = Math.max(...docs.map(doc => doc.score), 1e-10);
    container.append(el("h2", title + " · " + docs.length, "group-label"));
    for (const doc of docs.slice(0, rowLimits[key])) {
      const row = el("button", "", "result-row");
      row.type = "button";
      row.dataset.path = doc.path;
      row.setAttribute("aria-pressed", String(doc.path === selected?.path));
      row.append(el("span", doc.title, "result-title"), el("span", countLabel(doc.hits.length), "hit-count"));
      const details = doc.script === "wylie" ? "Wylie · " + doc.hits[0].location : doc.hits[0].location;
      row.append(el("span", details, "result-location"));
      if (key === "literature") {
        const meter = el("meter");
        meter.min = 0;
        meter.max = 100;
        meter.value = Math.min(100, 100 * doc.score / max);
        meter.setAttribute("aria-label", "Relative relevance " + Math.round(meter.value) + "%");
        meter.title = meter.getAttribute("aria-label");
        row.append(meter);
      }
      row.addEventListener("click", () => {
        for (const other of container.querySelectorAll(".result-row")) {
          other.setAttribute("aria-pressed", String(other === row));
        }
        openResult(doc);
      });
      container.append(row);
    }
    if (docs.length > rowLimits[key]) {
      const more = el("button", "Show more " + title.toLowerCase(), "outline more");
      more.addEventListener("click", () => {
        const offset = rowLimits[key];
        rowLimits[key] += 32;
        renderResults();
        [...container.querySelectorAll(".result-row")].find(row => row.dataset.path === docs[offset].path)?.focus();
      });
      container.append(more);
    }
  }
  if (!retained) renderPreview();
}

function contextWords(text, side) {
  // Break Tibetan syllables at either tsheg before applying word boundaries.
  const segments = contextSegmenter.segment(text.replace(/[་༌]/gu, " "));
  const words = [];
  for (const { segment, index, isWordLike } of segments) {
    if (!isWordLike) continue;
    const apostrophe = /['’]/u.test(text[index - 1] || "") ? "'" : "";
    words.push(apostrophe + segment);
    if (side === "after" && words.length === 3) break;
  }
  return side === "before" ? words.slice(-3).reverse() : words;
}

function renderConcordance(documents) {
  const rows = documents.flatMap(doc => doc.hits.map((hit, index) => ({
    doc, hit, index, words: contextWords(hit[contextSide], contextSide),
  })));
  rows.sort((a, b) => {
    for (let i = 0; i < 3; i++) {
      if (a.words[i] === b.words[i]) continue;
      if (a.words[i] === undefined || b.words[i] === undefined) return a.words[i] === undefined ? 1 : -1;
      const order = contextCollator.compare(a.words[i], b.words[i]);
      if (order) return order;
    }
    return 0;
  });
  $("result-summary").textContent = searchMessage || (attempted
    ? countLabel(rows.length) + " in " + documents.length.toLocaleString() + (documents.length === 1 ? " document" : " documents")
    : "Search to compare the words around each occurrence.");
  $("concordance").querySelector(".concordance-heading").hidden = !rows.length;
  const container = $("concordance-rows");
  container.replaceChildren();

  function appendRows(offset) {
    const next = Math.min(offset + 80, rows.length);
    const fragment = document.createDocumentFragment();
    for (const { doc, hit, index } of rows.slice(offset, next)) {
      const row = el("button", "", "concordance-row");
      row.type = "button";
      row.dataset.path = doc.path;
      row.dataset.hit = index;
      const line = el("span", "", "concordance-columns");
      for (const field of ["before", "matched", "after"]) {
        const original = hit[field].trim();
        const text = el(field === "matched" ? "mark" : "span", original, "context-" + field);
        if (tibetan(original)) {
          text.classList.add("tibetan");
          text.lang = "bo";
        }
        if (field === "matched") line.append(text);
        else {
          const context = el("span", "", "context-edge");
          context.append(text);
          line.append(context);
        }
      }
      const source = el("span", doc.title + " · " + hit.location, "concordance-source");
      source.title = source.textContent;
      row.append(line, source);
      row.addEventListener("click", () => openResult(doc, index));
      fragment.append(row);
    }
    const first = fragment.firstElementChild;
    if (next < rows.length) {
      const more = el("button", "Show more hits", "outline more");
      more.type = "button";
      more.addEventListener("click", () => {
        more.remove();
        appendRows(next)?.focus();
      });
      fragment.append(more);
    }
    container.append(fragment);
    syncConcordanceSelection();
    return first;
  }
  appendRows(0);
}

function syncConcordanceSelection() {
  if (resultsView !== "concordance") return;
  const open = !$("preview").hidden;
  for (const row of $("concordance-rows").querySelectorAll(".concordance-row")) {
    if (open && visibleOcrPage?.hit !== null && row.dataset.path === selected?.path && Number(row.dataset.hit) === matchIndex) {
      row.setAttribute("aria-current", "true");
    } else {
      row.removeAttribute("aria-current");
    }
  }
}

function openResult(doc, index = 0) {
  $("classification-message").textContent = "";
  selected = doc;
  $("preview").hidden = false;
  renderPreview(index);
  $("preview").focus({ preventScroll: true });
}

function closeConcordanceSource() {
  clearVisibleOcr();
  previewRequest?.abort();
  releaseImage();
  clearContinuousPdf();
  closeLookup();
  $("preview").hidden = true;
  setLookupTerm();
  syncConcordanceSelection();
}

function continuousPdf(doc, hit) {
  return Boolean(native?.pdfPreview) && doc?.script === "literature" && pdf(doc)
    && Boolean(hit?.location.startsWith("Page "));
}

function setPreviewTab(scan) {
  const wordPreview = word(selected);
  const hit = selected?.hits[matchIndex];
  const continuous = scan && (wordPreview || continuousPdf(selected, hit));
  const split = scan && !continuous && hit?.location.startsWith("OCR · ");
  if (!split) clearVisibleOcr();
  $("scan").classList.toggle("with-ocr", Boolean(split));
  $("ocr-page").hidden = !split;
  $("active-excerpt").hidden = Boolean(split);
  if (!continuous && nativePdfRequest !== null) clearContinuousPdf();
  $("text-tab").hidden = continuous && !wordPreview;
  $("text-tab").disabled = false;
  $("scan-tab").textContent = wordPreview ? "Document" : "PDF";
  $("scan-tab").hidden = !wordPreview && (continuous || !selected || !pdf(selected) || !selected.hits.some(hit => hit.page));
  $("text-tab").setAttribute("aria-pressed", String(!scan));
  $("scan-tab").setAttribute("aria-pressed", String(scan));
  $("scan").hidden = !scan || continuous;
  $("passages").hidden = scan;
  $("continuous-pdf").hidden = !continuous;
  $("continuous-caption").hidden = !continuous;
  $("match-text").hidden = !continuous;
  scheduleNativePdfFrame();
  document.querySelector(".workspace").classList.toggle("showing-pdf", scan);
}

function markedText(before, matched, after) {
  const text = el("p", "", tibetan(before + matched + after) ? "tibetan selectable" : "selectable");
  if (text.classList.contains("tibetan")) text.lang = "bo";
  text.append(before, el("mark", matched), after);
  return text;
}

function renderPreview(index = 0) {
  clearVisibleOcr();
  previewRequest?.abort();
  releaseImage();
  clearContinuousPdf();
  closeLookup();
  $("preview-empty").hidden = Boolean(selected);
  $("preview-body").hidden = !selected;
  $("source-options").open = false;
  matchIndex = 0;
  if (!selected) {
    setPreviewTab(false);
    setLookupTerm();
    return;
  }

  const doc = selected;
  $("preview-title").textContent = doc.title;
  $("preview-source").textContent = doc.script === "literature" ? "Secondary literature" :
    doc.script === "wylie" ? "Tibetan texts · Wylie source" : "Tibetan texts";
  $("classification").value = library?.overrides?.[doc.path] || "";
  $("classification").disabled = Boolean(library?.progress || pendingIndex);
  $("open-source").hidden = !native?.openSource;
  const hasCompanion = pdf(doc) && doc.hits.some(hit => hit.location.startsWith("OCR"));
  $("show-ocr-text").hidden = !native?.revealCompanion || !hasCompanion;
  $("edit-ocr-text").hidden = !native?.editCompanion || !hasCompanion;
  $("companion-status").hidden = true;
  $("previous-match").disabled = doc.hits.length < 2;
  $("next-match").disabled = doc.hits.length < 2;
  $("passages").replaceChildren();
  showMatch(index, word(doc) || (pdf(doc) && Boolean(doc.hits[index].page)));
}

function renderPassages() {
  const doc = selected;
  const list = $("passages");
  // Keep the active match in the rendered window for documents with many hits.
  const limit = 40;
  const start = Math.floor(matchIndex / limit) * limit;
  if (list.firstElementChild?.dataset.index !== String(start)) {
    list.replaceChildren();
    doc.hits.slice(start, start + limit).forEach((hit, offset) => {
      const index = start + offset;
      const article = el("article", "", "passage");
      article.dataset.index = index;
      const header = el("header");
      header.append(el("span", hit.location, "label"));
      if (hit.page && pdf(doc)) {
        const jump = el("button", "View page", "outline");
        jump.setAttribute("aria-label", "View occurrence " + (index + 1) + " on PDF page " + hit.page);
        jump.addEventListener("click", () => showMatch(index, true));
        header.append(jump);
      }
      article.append(header, markedText(hit.before, hit.matched, hit.after));
      list.append(article);
    });
  }
  for (const article of list.children) {
    if (Number(article.dataset.index) === matchIndex) {
      article.setAttribute("aria-current", "true");
      article.scrollIntoView({ block: "nearest" });
    } else {
      article.removeAttribute("aria-current");
    }
  }
}

function showMatch(index, scan = !$("scan").hidden || !$("continuous-pdf").hidden) {
  const doc = selected;
  if (!doc) return;
  matchIndex = (index + doc.hits.length) % doc.hits.length;
  const hit = doc.hits[matchIndex];
  syncConcordanceSelection();
  $("match-count").textContent = (matchIndex + 1) + " of " + doc.hits.length;
  $("scan-tab").disabled = !word(doc) && !hit.page;
  previewRequest?.abort();

  setPreviewTab(scan && (word(doc) || (pdf(doc) && Boolean(hit.page))));
  if (!$("continuous-pdf").hidden) showContinuousPdf(doc, hit);
  else if (!$("scan").hidden) showScan(hit);
  else renderPassages();
  setLookupTerm();
}

function setLookupTerm(selection = "") {
  const active = !$("preview").hidden && !$("preview-body").hidden && visibleOcrPage?.hit !== null;
  const match = active ? selected?.hits[matchIndex]?.matched || "" : "";
  const term = (selection.trim() || match).trim().replace(/\s+/gu, " ").replaceAll("༌", "་")
    .replace(/་ (?=[\u0f00-\u0fff])/gu, "་");
  const tooLong = [...term].length > 256;
  lookupTerm = tooLong ? "" : term;
  $("lookup-steinert").disabled = !lookupTerm;
  $("lookup-bdrc").disabled = !lookupTerm;
  const hint = $("lookup-hint");
  hint.textContent = tooLong ? "Select up to 256 characters" : term
    ? (selection.trim() ? "Selection · " : "Match · ") + term
    : "Select a word or phrase";
  hint.title = hint.textContent;
}

function updateLookupTerm() {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed || $("preview-body").hidden || $("search-workspace").hidden) {
    restoreNativeLookupTerm();
    return;
  }
  const passage = node => (node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement)?.closest(".preview-content .selectable");
  const range = selection.getRangeAt(0);
  const start = passage(range.startContainer);
  if (!start || start !== passage(range.endContainer)) {
    restoreNativeLookupTerm();
    return;
  }
  setLookupTerm(selection.toString());
}

function restoreNativeLookupTerm() {
  setLookupTerm(nativePdfRequest !== null && !$("continuous-pdf").hidden ? nativePdfSelection : "");
}

function switchWorkspace(dictionary) {
  $("search-workspace").hidden = dictionary;
  $("dictionary-workspace").hidden = !dictionary;
  $("search-view").setAttribute("aria-pressed", String(!dictionary));
  $("dictionary-view").setAttribute("aria-pressed", String(dictionary));
  scheduleNativePdfFrame();
}

function dictionaryEntry(entry, heading) {
  const row = el("article", "", "dictionary-entry");
  const source = entry.source.replace(/^\d+-/u, "").replaceAll("_", " ");
  const headword = el(heading, entry.unicode || entry.headword, entry.unicode ? "tibetan dictionary-headword" : "");
  if (entry.unicode) headword.lang = "bo";
  const forms = el("p", entry.unicode ? entry.headword + " · " + source : source, "muted");
  row.append(headword, forms, el("p", entry.unicode_definition || entry.definition, "definition"));
  return row;
}

async function searchDictionary() {
  clearTimeout(dictionaryDebounce);
  dictionaryRequest?.abort();
  const controller = new AbortController();
  dictionaryRequest = controller;
  const input = $("dictionary-query");
  const raw = input.value.trim();
  input.classList.toggle("tibetan", tibetan(raw));
  const status = $("dictionary-status");
  const entries = $("dictionary-entries");
  entries.replaceChildren();
  status.textContent = raw ? "Looking up…" : "";
  try {
    const params = new URLSearchParams({ q: raw, mode: $("dictionary-mode").value });
    const data = await api("api/dictionary?" + params, { signal: controller.signal });
    if (controller.signal.aborted) return;
    if (!data.source_count) {
      status.textContent = "The offline Steinert data are not installed.";
      return;
    }
    $("dictionary-source").textContent = data.source_count + " public dictionaries · Local lookup";
    status.textContent = raw
      ? (data.entries.length
          ? (data.fallback ? "Closest headword “" + data.key + "” · " : "")
            + (data.more ? "First " : "") + data.entries.length + (data.entries.length === 1 ? " entry" : " entries")
          : "No entries for “" + data.key + "”.")
      : "Enter a Tibetan word or phrase.";
    for (const entry of data.entries) entries.append(dictionaryEntry(entry, "h2"));
  } catch (error) {
    if (!controller.signal.aborted) status.textContent = error.message;
  }
}

function openBdrc(url) {
  if (native?.openLookup) native.openLookup.postMessage(url);
  else window.open(url, "_blank", "noopener,noreferrer");
}

function closeLookup() {
  lookupRequest?.abort();
  $("lookup-panel").hidden = true;
}

async function showLookup(service, term = lookupTerm) {
  if (!term) return;
  closeLookup();
  const controller = new AbortController();
  lookupRequest = controller;
  const signal = controller.signal;
  const panel = $("lookup-panel");
  const entries = $("lookup-entries");
  $("lookup-title").textContent = service === "steinert" ? "Steinert dictionary" : "BDRC e-texts";
  const actions = el("div", "", "lookup-actions");
  const results = el("div");
  results.append(el("p", "Looking up…", "muted"));
  entries.replaceChildren(el("p", term, tibetan(term) ? "tibetan lookup-term" : "lookup-term"), results, actions);
  panel.hidden = false;
  panel.scrollTop = 0;
  if (service === "steinert") {
    const full = el("button", "Open Dictionary", "outline");
    full.addEventListener("click", () => {
      $("dictionary-query").value = term;
      $("dictionary-mode").value = "smart";
      switchWorkspace(true);
      searchDictionary();
    });
    actions.append(full);
    try {
      const data = await api("api/dictionary?" + new URLSearchParams({ q: term, mode: "smart" }), { signal });
      if (signal.aborted) return;
      results.replaceChildren();
      if (!data.source_count || !data.entries.length) {
        results.append(el("p", data.source_count
          ? "No entries found." : "The offline Steinert data are not installed.", "muted"));
      }
      if (data.fallback) results.append(el("p", "Closest headword · " + data.key, "muted"));
      for (const entry of data.entries.slice(0, 5)) results.append(dictionaryEntry(entry, "h3"));
    } catch (error) {
      if (!signal.aborted) results.replaceChildren(el("p", error.message, "muted"));
    }
    return;
  }
  const url = new URL("https://library.bdrc.io/osearch/search");
  url.search = new URLSearchParams({ advanced: "true", q: term, "etext_search[0]": "true" });
  const button = el("button", "Open BDRC search", "outline");
  button.addEventListener("click", () => openBdrc(url.href));
  actions.append(button);
  try {
    const data = await api("api/bdrc?" + new URLSearchParams({ q: term }), { signal });
    if (signal.aborted) return;
    results.replaceChildren();
    if (!data.length) results.append(el("p", "No public e-text excerpts found.", "muted"));
    for (const entry of data) {
      const row = el("article", "", "dictionary-entry");
      const title = el("h3", entry.title);
      const excerpt = el("p", "", "bdrc-excerpt");
      if (tibetan(entry.excerpt)) excerpt.classList.add("tibetan");
      for (const [index, part] of entry.excerpt.split(/<\/?em>/u).entries()) {
        excerpt.append(index % 2 ? el("mark", part) : document.createTextNode(part));
      }
      const url = new URL("/show/bdr:" + entry.instance, "https://library.bdrc.io");
      url.search = new URLSearchParams({
        scope: "bdr:" + entry.scope,
        openEtext: "bdr:" + entry.volume,
        startChar: entry.start,
        ETkeyword: entry.keyword,
      });
      url.hash = "open-viewer";
      const open = el("button", "Open e-text", "outline");
      open.addEventListener("click", () => openBdrc(url.href));
      row.append(title, excerpt, open);
      if (entry.scan) {
        const scan = el("button", "Open scan", "outline");
        const scanUrl = new URL("https://library.bdrc.io/scripts/embed-iframe.html");
        scanUrl.search = new URLSearchParams({ work: "bdr:M" + entry.scan, uilang: "en" });
        scan.addEventListener("click", () => openBdrc(scanUrl.href));
        row.append(scan);
      }
      results.append(row);
    }
  } catch (error) {
    if (!signal.aborted) {
      const retry = el("button", "Retry", "outline");
      retry.addEventListener("click", () => showLookup(service, term));
      results.replaceChildren(el("p", "BDRC excerpts are unavailable right now.", "muted"), retry);
    }
  }
}

function clearContinuousPdf() {
  if (nativePdfRequest !== null) nativePreviewChannel?.postMessage({ action: "clear" });
  nativePreviewChannel = null;
  nativePdfRequest = null;
  nativePdfSelection = "";
  $("continuous-excerpt").hidden = true;
  $("match-text").setAttribute("aria-expanded", "false");
}

function showContinuousPdf(doc, hit) {
  const wordPreview = word(doc);
  $("continuous-caption").textContent = wordPreview ? "Opening Word preview…" : "Match on page " + hit.page;
  const excerpt = $("continuous-excerpt");
  excerpt.replaceChildren(markedText(hit.before, hit.matched, hit.after));

  const id = ++nativePdfSequence;
  nativePdfRequest = id;
  nativePdfSelection = "";
  nativePreviewChannel = wordPreview ? native.wordPreview : native.pdfPreview;
  const frame = nativePdfFrame();
  if (wordPreview) {
    let occurrence = 0;
    for (let i = 0; i < matchIndex; i++) {
      if (doc.hits[i].matched === hit.matched) occurrence++;
    }
    nativePreviewChannel.postMessage({ action: "show", id, path: doc.path, text: hit.matched, occurrence, frame });
  } else {
    nativePreviewChannel.postMessage({
      action: "show", id, path: doc.path, page: hit.page, start: hit.start,
      text: hit.matched, fingerprint: hit.fingerprint, frame,
    });
  }
}

function nativePdfFrame() {
  if ($("continuous-pdf").hidden || $("preview").hidden || $("search-workspace").hidden ||
    $("source-options").open || $("folders-dialog").open || $("ocr-dialog").open) return null;
  const { x, y, width, height } = $("pdf-pages").getBoundingClientRect();
  return width > 0 && height > 0 ? [x, y, width, height, window.innerWidth, window.innerHeight] : null;
}

function scheduleNativePdfFrame() {
  if (nativePdfRequest === null || nativePdfFramePending) return;
  nativePdfFramePending = true;
  requestAnimationFrame(() => {
    nativePdfFramePending = false;
    if (nativePdfRequest !== null) {
      nativePreviewChannel?.postMessage({ action: "frame", id: nativePdfRequest, frame: nativePdfFrame() });
    }
  });
}

window.corpusPdfOpened = (id, page, count, highlighted) => {
  if (id !== nativePdfRequest) return;
  if (page === null) {
    $("continuous-caption").textContent = highlighted ? "Match in document" : "Highlight unavailable";
    return;
  }
  $("continuous-caption").textContent = highlighted
    ? "Match on p. " + page + " of " + count
    : "Page " + page + " of " + count + " · Highlight unavailable";
};

window.corpusPdfFailed = (id, message) => {
  if (id === nativePdfRequest) $("continuous-caption").textContent = message;
};

window.corpusPdfSelection = (id, text) => {
  if (id !== nativePdfRequest) return;
  nativePdfSelection = text;
  restoreNativeLookupTerm();
};

window.corpusPdfNext = id => {
  if (id === nativePdfRequest && nativePdfFrame()) showMatch(matchIndex + 1);
};

window.corpusPdfSearch = () => {
  query.focus();
  query.select();
};

if (native?.pdfPreview || native?.wordPreview) {
  new ResizeObserver(scheduleNativePdfFrame).observe($("pdf-pages"));
  window.addEventListener("scroll", scheduleNativePdfFrame, true);
  window.addEventListener("resize", scheduleNativePdfFrame);
  new MutationObserver(scheduleNativePdfFrame).observe($("source-options"), {
    attributes: true, attributeFilter: ["open"],
  });
  const dialogs = new MutationObserver(scheduleNativePdfFrame);
  for (const id of ["folders-dialog", "ocr-dialog"]) {
    dialogs.observe($(id), { attributes: true, attributeFilter: ["open"] });
  }
}

function releaseImage() {
  const image = $("scan-image");
  image.hidden = true;
  image.removeAttribute("src");
  if (imageUrl) URL.revokeObjectURL(imageUrl);
  imageUrl = undefined;
}

function scrollToMatch(pane, marker) {
  if (!marker) return;
  pane.scrollTop += marker.getBoundingClientRect().top - pane.getBoundingClientRect().top
    - pane.clientHeight / 3;
}

async function showScan(hit) {
  const controller = new AbortController();
  previewRequest = controller;
  const signal = controller.signal;
  const isOcr = hit.location.startsWith("OCR · ");
  const params = new URLSearchParams({ path: selected.path, page: hit.page });
  const caption = $("scan-caption");
  const label = "PDF page " + hit.page;
  const image = $("scan-image");
  const page = $("pdf-page");
  const ocr = $("ocr-page");
  const excerpt = $("active-excerpt");
  const sameScan = isOcr && image.dataset.page === String(params) && image.dataset.kind === "ocr" && !image.hidden;
  if (!sameScan) {
    releaseImage();
    caption.textContent = "Loading page " + hit.page + "…";
    page.scrollTop = 0;
  }
  image.dataset.page = String(params);
  image.dataset.kind = isOcr ? "ocr" : "native";
  excerpt.replaceChildren(isOcr ? "" : markedText(hit.before, hit.matched, hit.after));

  if (isOcr) {
    if (!visibleOcrPage || visibleOcrPage.path !== selected.path || visibleOcrPage.page !== hit.page) {
      clearVisibleOcr();
      visibleOcrPage = { path: selected.path, page: hit.page, controller: new AbortController() };
      ocr.replaceChildren(el("p", "Loading OCR text…", "muted"));
    }
    visibleOcrPage.hit = hit;
    paintOcrPage(visibleOcrPage);
    refreshVisibleOcr();
  } else {
    params.set("start", hit.start);
    params.set("text", hit.matched);
    params.set("fingerprint", hit.fingerprint);
  }
  if (sameScan) return;
  try {
    const response = await fetch("api/page?" + params, { signal });
    if (!response.ok) {
      const problem = await response.json();
      throw new Error(problem.error || "Page " + hit.page + " could not be displayed.");
    }
    const blob = await response.blob();
    if (signal.aborted) return;
    imageUrl = URL.createObjectURL(blob);
    image.src = imageUrl;
    await image.decode();
    if (signal.aborted) return;
    image.hidden = false;
    caption.textContent = label;
    const top = response.headers.get("x-corpus-hit-y");
    if (top !== null) {
      page.scrollTop += image.getBoundingClientRect().top - page.getBoundingClientRect().top
        + Number(top) * image.clientHeight - page.clientHeight / 3;
    }
  } catch (error) {
    if (!signal.aborted) caption.textContent = error.message;
  }
}

function clearVisibleOcr() {
  visibleOcrPage?.controller.abort();
  visibleOcrPage = null;
}

function paintOcrPage(view) {
  if (view.text === undefined) return;
  const pane = $("ocr-page");
  if (view.hit && view.fingerprint === view.hit.fingerprint) {
    renderOcrText(pane, view.text, view.hit);
  } else {
    const top = pane.scrollTop;
    const text = el("p", view.text, tibetan(view.text) ? "tibetan selectable" : "selectable");
    pane.replaceChildren(text);
    pane.scrollTop = top;
  }
}

function refreshVisibleOcr() {
  const view = visibleOcrPage;
  if (!view || $("scan").hidden || $("preview").hidden) return;
  if (view.loading) return view.loading;
  const params = new URLSearchParams({ path: view.path, page: view.page });
  if (view.revision) params.set("revision", view.revision);
  view.loading = api("api/ocr-preview?" + params, { signal: view.controller.signal }).then(data => {
    if (visibleOcrPage !== view) return;
    view.available = true;
    if (data.text === undefined) return;
    view.revision = data.revision;
    view.text = data.text;
    view.fingerprint = data.fingerprint;
    paintOcrPage(view);
  }).catch(error => {
    if (visibleOcrPage !== view) return;
    view.available = false;
    if (view.text === undefined) $("ocr-page").replaceChildren(el("p", error.message, "muted"));
  }).finally(() => { view.loading = null; });
  return view.loading;
}

function retainOcrPage(documents) {
  const view = visibleOcrPage;
  if (!view?.available || $("scan").hidden || $("preview").hidden) return false;
  const updated = documents.find(doc => doc.path === view.path);
  let nearest = -1;
  let distance = Infinity;
  for (const [index, hit] of (updated?.hits || []).entries()) {
    if (hit.page !== view.page || !hit.location.startsWith("OCR · ")) continue;
    const offset = Math.abs(hit.start - (view.hit?.start ?? 0));
    if (offset >= distance) continue;
    nearest = index;
    distance = offset;
  }
  if (nearest >= 0) {
    selected = updated;
    matchIndex = nearest;
    view.hit = updated.hits[nearest];
    $("passages").replaceChildren();
    $("match-count").textContent = (nearest + 1) + " of " + updated.hits.length;
    $("previous-match").disabled = updated.hits.length < 2;
    $("next-match").disabled = updated.hits.length < 2;
    $("text-tab").disabled = false;
  } else if (!view.hit || view.fingerprint !== view.hit.fingerprint) {
    view.hit = null;
    $("match-count").textContent = "No match on this page";
    $("previous-match").disabled = true;
    $("next-match").disabled = true;
    $("text-tab").disabled = true;
  } else {
    return false;
  }
  paintOcrPage(view);
  setLookupTerm();
  return true;
}

function renderOcrText(pane, source, hit) {
  const bytes = new TextEncoder().encode(source);
  const decoder = new TextDecoder();
  const matched = decoder.decode(bytes.subarray(hit.start, hit.end));
  if (matched !== hit.matched) {
    const text = el("p", source, tibetan(source) ? "tibetan selectable" : "selectable");
    pane.replaceChildren(text);
    return;
  }
  const text = markedText(decoder.decode(bytes.subarray(0, hit.start)), matched,
    decoder.decode(bytes.subarray(hit.end)));
  pane.replaceChildren(text);
  scrollToMatch(pane, text.querySelector("mark"));
}

function syncFolderControls() {
  const busy = folderSaving || Boolean(library?.progress) || pendingIndex === "remove" || pendingIndex === "folders";
  for (const id of ["index-button", "add-folder"]) $(id).disabled = busy;
  for (const control of $("folder-list").querySelectorAll("button, input, select")) control.disabled = busy;
  const unavailable = new Set(library?.report.unavailable_folders || []);
  for (const row of $("folder-list").children) {
    row.querySelector(".folder-unavailable").hidden = !unavailable.has(row.dataset.savedPath);
  }
}

function renderStatus(state) {
  const previous = library;
  library = state;
  if (!previous || previous.generation !== state.generation) {
    const counts = [$("all-count"), $("literature-count"), $("project-count")];
    const values = [state.report.indexed, state.report.literature, state.report.project];
    counts.forEach((node, i) => { node.textContent = values[i] ? values[i].toLocaleString() : ""; });
    const scans = state.report.needs_ocr;
    const skipped = state.report.skipped;
    const count = scans.length + skipped.length;
    $("issues").hidden = !count;
    $("issue-summary").textContent = count + " files need attention";
    $("needs-ocr").hidden = !scans.length;
    const eligible = new Set(scans);
    for (const path of selectedOcrFiles) {
      if (!eligible.has(path)) selectedOcrFiles.delete(path);
    }
    $("ocr-files").replaceChildren(...scans.map(path => {
      const row = el("li", "", "ocr-file");
      const name = el("label");
      name.title = path;
      const check = el("input");
      check.type = "checkbox";
      check.value = path;
      check.checked = selectedOcrFiles.has(path);
      check.addEventListener("change", () => {
        if (check.checked) selectedOcrFiles.add(path);
        else selectedOcrFiles.delete(path);
        updateOcrSelection();
      });
      name.append(check, el("span", ocrFileName(path)));
      const run = el("button", "Apple Vision", "outline");
      run.type = "button";
      run.setAttribute("aria-label", "Run Apple Vision on " + name.textContent);
      run.addEventListener("click", () => openOcr("vision", [path]));
      row.append(name, run);
      return row;
    }));
    $("issue-list").replaceChildren(...skipped.slice(0, 100).map(message => el("li", message)));
  }
  $("index-status").textContent = state.progress || (!state.startup_check && state.error) || (state.folders.length
    ? state.report.indexed.toLocaleString() + " files indexed"
    : "No folders indexed");
  const check = state.startup_check;
  const startup = $("startup-status");
  startup.hidden = !check?.folders;
  if (check?.folders) {
    const folders = check.folders.toLocaleString() + (check.folders === 1 ? " folder" : " folders");
    const files = check.files.toLocaleString() + (check.files === 1 ? " source file" : " source files");
    const unavailable = check.unavailable ? " · " + check.unavailable.toLocaleString() + " unavailable" : "";
    const change = check.changes;
    const details = !change ? "First inventory saved." : change.added || change.removed
      ? change.added.toLocaleString() + " added · " + change.removed.toLocaleString() + " removed"
      : "Same file list.";
    const summary = "At launch · " + folders + ", " + files + unavailable + ". " + details;
    if (startup.textContent !== summary) startup.textContent = summary;
  }
  updateOcrSelection();
  $("classification").disabled = Boolean(state.progress);
  syncFolderControls();
}

async function poll() {
  clearTimeout(indexTimer);
  statusRequest?.abort();
  const controller = new AbortController();
  statusRequest = controller;
  try {
    const state = await api("api/status", { signal: controller.signal });
    if (controller.signal.aborted) return;
    const previous = library;
    const hasNewIndex = (previous?.generation ?? 0) !== state.generation;
    renderStatus(state);
    if (state.progress) {
      if (pendingIndex === "classification") {
        $("classification-message").textContent = "Refreshing index…";
      } else {
        $("folder-message").textContent = state.progress;
      }
    } else if (pendingIndex) {
      const completed = pendingIndex;
      pendingIndex = null;
      const message = completed === "classification" ? $("classification-message") : $("folder-message");
      message.textContent = state.error || ({
        classification: "Classification saved.",
        remove: "Folder removed from search.",
      })[completed] || "Index updated.";
      message.classList.toggle("error", !!state.error);
      if (!state.error && completed === "remove") {
        const saved = new Set(state.folders.map(folder => folder.path));
        for (const row of [...$("folder-list").children]) {
          if (row.dataset.savedPath && !saved.has(row.dataset.savedPath)) row.remove();
        }
      }
      if (!state.error && completed === "folders") {
        syncFolderRows(state.folders);
        if (!state.report.needs_ocr.length && !state.report.skipped.length && !state.report.unavailable_folders.length) {
          $("folders-dialog").close();
        }
      }
      syncFolderControls();
      search();
    } else if (hasNewIndex || previous?.progress) {
      $("folder-message").textContent = state.error || "";
      $("folder-message").classList.toggle("error", !!state.error);
      if (hasNewIndex) {
        await refreshVisibleOcr();
        if (!controller.signal.aborted) search(true);
      }
    }
  } catch (error) {
    if (controller.signal.aborted) return;
    $("index-status").textContent = error.message;
  } finally {
    if (statusRequest === controller) {
      indexTimer = setTimeout(poll, library?.progress || pendingIndex ? 350 : 2000);
      refreshVisibleOcr();
    }
  }
}

function ocrMessage(text, failed = false) {
  const message = $("ocr-message");
  message.textContent = text || "";
  message.classList.toggle("error", failed);
}

function ocrFileName(path) {
  return path.split("/").at(-1);
}

function updateOcrSelection() {
  const count = selectedOcrFiles.size;
  const busy = Boolean(library?.progress || ocrState?.running || ocrState?.activity);
  const review = $("review-yigdzin");
  review.textContent = count ? "Review " + count + " for Yigdzin" : "Review selection for Yigdzin";
  review.disabled = !count || busy;
  for (const button of $("ocr-files").querySelectorAll("button")) button.disabled = busy;
}

const visionLanguages = [
  ["auto", "Detect automatically"], ["en-US", "English"], ["de-DE", "German"],
  ["fr-FR", "French"], ["es-ES", "Spanish"], ["it-IT", "Italian"],
  ["pt-BR", "Portuguese"], ["nl-NL", "Dutch"], ["ko-KR", "Korean"],
  ["zh-Hans", "Chinese · Simplified"], ["zh-Hant", "Chinese · Traditional"], ["ja-JP", "Japanese"],
];

$("ocr-language").replaceChildren(...visionLanguages.map(([code, title]) => {
  const option = el("option", title);
  option.value = code;
  return option;
}));

function showOcrApproval(approval) {
  ocrApproval = approval;
  $("ocr-approval").hidden = !approval;
  $("run-ocr").hidden = !approval;
  if (!approval) return;
  const remote = Boolean(approval.workspace);
  $("ocr-billing-label").hidden = !remote;
  $("ocr-billing").hidden = !remote;
  $("ocr-billing").textContent = approval.workspace?.name || "";
  const pages = approval.files.reduce((total, file) => total + file.pages, 0);
  $("ocr-pages").textContent = pages.toLocaleString();
  $("ocr-review-files").replaceChildren(...approval.files.map(file => {
    const row = el("li", ocrFileName(file.path) + " · " + file.pages.toLocaleString()
      + (file.pages === 1 ? " page" : " pages"));
    row.title = file.path;
    return row;
  }));
  $("ocr-confirmation").textContent = remote
    ? "These PDFs will upload to Modal and use compute in the workspace above. OCR text is saved beside each PDF."
    : "Apple Vision runs on this Mac and adds an invisible text layer to a searchable copy.";
  $("run-ocr").textContent = remote ? "Upload and run OCR" : "Run on this Mac";
}

async function ocrPost(action, value = {}) {
  return api("api/ocr/" + action, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(value),
  });
}

function updateOcrControls() {
  const remote = ocrMode === "yigdzin" || ocrMode === "settings";
  const busy = Boolean(ocrState?.running || ocrState?.activity);
  $("ocr-options").hidden = ocrMode !== "vision";
  $("modal-connection").hidden = !remote;
  $("ocr-language").disabled = busy || !ocrState;
  $("connect-modal").disabled = busy || !ocrState?.client;
  $("connect-modal").textContent = ocrState?.signed_in ? "Change workspace" : "Connect Modal";
  $("open-modal-sign-in").hidden = !native?.openModalSignIn || !ocrState?.sign_in_url;
  $("ocr-connected").textContent = ocrState?.workspace ? "Connected to " + ocrState.workspace.name :
    ocrState?.signed_in ? "Modal sign-in saved. The workspace is checked before upload." :
    ocrState?.client ? "Connect your own Modal workspace to run OCR." :
    "The bundled Modal client is missing. Reopen the current Mac build.";
  const ready = !remote || (ocrState?.client && ocrState?.signed_in);
  $("review-ocr").hidden = !ocrTargets || !ready || Boolean(ocrApproval);
  $("review-ocr").disabled = busy || !ocrState;
  $("run-ocr").disabled = busy || !ocrState;
  updateOcrSelection();
}

function renderOcrJobs(state) {
  const jobs = $("ocr-jobs");
  jobs.hidden = !state.jobs.length;
  const remaining = state.jobs.filter(file => file.status === "queued" || file.status === "running").length;
  jobs.textContent = state.running && remaining ? "OCR jobs · " + remaining + " left" : "OCR jobs";
  const list = $("ocr-job-list");
  list.hidden = ocrMode !== "jobs" || !state.jobs.length;
  list.replaceChildren(...state.jobs.map(file => {
    const row = el("li");
    row.title = file.path;
    row.append(el("strong", ocrFileName(file.path)),
      el("p", file.message, file.status === "failed" ? "error" : "muted"));
    return row;
  }));
}

async function refreshOcr() {
  clearTimeout(ocrTimer);
  const sequence = ++ocrStatusSequence;
  const state = await api("api/ocr/status");
  if (sequence !== ocrStatusSequence) return;
  ocrState = state;
  updateOcrControls();
  renderOcrJobs(state);
  if (state.activity || (!ocrTargets && state.message)) ocrMessage(state.activity || state.message, state.failed);
  if (state.running || state.activity) scheduleOcrRefresh();
}

function scheduleOcrRefresh() {
  clearTimeout(ocrTimer);
  ocrTimer = setTimeout(() => refreshOcr().catch(error => {
    ocrMessage(error.message, true);
    scheduleOcrRefresh();
  }), 900);
}

async function reviewOcr() {
  const paths = ocrTargets;
  if (!paths) return;
  const engine = ocrMode, language = engine === "vision" ? $("ocr-language").value : "";
  showOcrApproval(null);
  $("review-ocr").disabled = true;
  ocrMessage(engine === "yigdzin" ? "Checking the PDFs and verifying the billing workspace…" : "Checking the PDF…");
  try {
    const approval = await ocrPost("prepare", { paths, engine, language });
    if (ocrTargets !== paths || (engine === "vision" && $("ocr-language").value !== language)) return;
    if (approval.workspace && ocrState) ocrState.workspace = approval.workspace;
    showOcrApproval(approval);
    ocrMessage("");
  } catch (error) {
    if (ocrTargets === paths) ocrMessage(error.message, true);
  } finally {
    updateOcrControls();
  }
}

async function openOcr(mode, paths = null) {
  ocrMode = mode;
  ocrTargets = paths;
  $("ocr-language").value = "auto";
  showOcrApproval(null);
  updateOcrControls();
  const target = $("ocr-target");
  target.hidden = !paths;
  target.textContent = mode === "yigdzin" ? paths.length + (paths.length === 1 ? " PDF selected" : " PDFs selected") :
    paths ? ocrFileName(paths[0]) : "";
  target.title = paths?.join("\n") || "";
  $("ocr-title").textContent = {
    vision: "Apple Vision · this Mac", yigdzin: "Yigdzin Tibetan OCR · Modal",
    settings: "Modal sign-in", jobs: "OCR jobs",
  }[mode];
  $("ocr-message").textContent = "";
  $("ocr-job-list").hidden = mode !== "jobs" || !ocrState?.jobs.length;
  $("ocr-dialog").showModal();
  try {
    await refreshOcr();
    if (mode === "yigdzin" && ocrTargets === paths && !$("review-ocr").hidden && !$("review-ocr").disabled) {
      await reviewOcr();
    }
  } catch (error) {
    ocrMessage(error.message, true);
  }
}

$("ocr-settings").addEventListener("click", () => openOcr("settings"));
$("ocr-jobs").addEventListener("click", () => openOcr("jobs"));
$("review-yigdzin").addEventListener("click", () => openOcr("yigdzin", [...selectedOcrFiles]));
$("close-ocr").addEventListener("click", () => $("ocr-dialog").close());
$("ocr-dialog").addEventListener("close", () => {
  if ($("ocr-dialog").open) return;
  ocrMode = null;
  ocrTargets = null;
  showOcrApproval(null);
});
$("ocr-language").addEventListener("change", () => {
  showOcrApproval(null);
  ocrMessage("");
  updateOcrControls();
});
$("open-modal-sign-in").addEventListener("click", () => {
  if (ocrState?.sign_in_url) native?.openModalSignIn?.postMessage(ocrState.sign_in_url);
});
async function connectModal() {
  $("connect-modal").disabled = true;
  showOcrApproval(null);
  try {
    await ocrPost("connect");
    await refreshOcr();
  } catch (error) {
    ocrMessage(error.message, true);
    updateOcrControls();
  }
}
$("connect-modal").addEventListener("click", connectModal);
$("review-ocr").addEventListener("click", reviewOcr);
$("run-ocr").addEventListener("click", async () => {
  const approval = ocrApproval;
  if (!approval) return;
  $("run-ocr").disabled = true;
  try {
    await ocrPost("run", { ticket: approval.ticket });
  } catch (error) {
    showOcrApproval(null);
    ocrMessage(error.message, true);
    updateOcrControls();
    return;
  }
  for (const { path } of approval.files) selectedOcrFiles.delete(path);
  const checks = $("ocr-files").querySelectorAll("input[type=checkbox]");
  for (const check of checks) check.checked = selectedOcrFiles.has(check.value);
  updateOcrSelection();
  $("ocr-dialog").close();
  $("folders-dialog").close();
  $("ocr-jobs").textContent = "OCR jobs";
  $("ocr-jobs").hidden = false;
  try {
    await refreshOcr();
  } catch {
    scheduleOcrRefresh();
  }
});

function addFolder(path = "", corpus = "mixed", saved = false) {
  const row = el("div", "", "folder-row");
  if (saved) {
    row.dataset.savedPath = path;
    row.dataset.corpus = corpus;
  }
  const field = el("input");
  field.type = "text";
  field.value = path;
  field.placeholder = "/path/to/folder";
  field.required = true;
  field.setAttribute("aria-label", "Folder path");
  const remove = el("button", "Remove", "outline");
  remove.type = "button";
  remove.addEventListener("click", () => {
    if (row.dataset.savedPath) saveFolders("api/folders/remove", { path: row.dataset.savedPath }, "remove");
    else row.remove();
  });
  const unavailable = el("p", "Folder unavailable", "muted folder-unavailable");
  unavailable.hidden = true;
  row.append(field, remove, unavailable);
  $("folder-list").append(row);
  if (!saved) field.focus();
}

window.corpusFolderChosen = path => { if (typeof path === "string" && path) addFolder(path); };

function syncFolderRows(folders) {
  $("folder-list").replaceChildren();
  for (const folder of folders) addFolder(folder.path, folder.corpus, true);
}

function manageFolders() {
  $("folder-message").textContent = library?.progress || "";
  $("folder-message").classList.remove("error");
  syncFolderRows(library?.folders || []);
  syncFolderControls();
  $("folders-dialog").showModal();
}

async function saveFolders(url, value, action) {
  folderSaving = true;
  syncFolderControls();
  $("folder-message").classList.remove("error");
  $("folder-message").textContent = action === "remove" ? "Removing folder from search…" : "Reading folders…";
  try {
    await api(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(value),
    });
    pendingIndex = action;
    poll();
  } catch (error) {
    $("folder-message").textContent = error.message;
    $("folder-message").classList.add("error");
  } finally {
    folderSaving = false;
    syncFolderControls();
  }
}

$("manage").addEventListener("click", manageFolders);
$("close-folders").addEventListener("click", () => $("folders-dialog").close());
const folderResize = $("resize-folders");
let folderDrag;
function resizeFolderDialog(width, height) {
  const dialog = $("folders-dialog");
  dialog.style.width = Math.max(0, width) + "px";
  dialog.style.height = Math.max(0, height) + "px";
}
folderResize.addEventListener("pointerdown", event => {
  if (event.button !== 0 || !event.isPrimary) return;
  const { width, height } = $("folders-dialog").getBoundingClientRect();
  folderDrag = { x: event.clientX, y: event.clientY, width, height };
  folderResize.setPointerCapture(event.pointerId);
});
folderResize.addEventListener("pointermove", event => {
  if (!event.isPrimary || !folderDrag) return;
  // The dialog stays centered, so the two edges each move half the size change.
  resizeFolderDialog(folderDrag.width + 2 * (event.clientX - folderDrag.x),
    folderDrag.height + 2 * (event.clientY - folderDrag.y));
});
folderResize.addEventListener("lostpointercapture", () => { folderDrag = null; });
folderResize.addEventListener("keydown", event => {
  const step = { ArrowRight: [24, 0], ArrowLeft: [-24, 0], ArrowDown: [0, 24], ArrowUp: [0, -24] }[event.key];
  if (!step) return;
  event.preventDefault();
  const { width, height } = $("folders-dialog").getBoundingClientRect();
  resizeFolderDialog(width + step[0], height + step[1]);
});
$("add-folder").addEventListener("click", () => native?.pickFolder ? native.pickFolder.postMessage(null) : addFolder());
$("folder-form").addEventListener("submit", event => {
  event.preventDefault();
  const folders = [...$("folder-list").children].map(row => {
    const path = row.querySelector("input").value.trim();
    return { path, corpus: path === row.dataset.savedPath ? row.dataset.corpus : "mixed" };
  });
  saveFolders("api/reindex", folders, "folders");
});

$("classification").addEventListener("change", async event => {
  if (!selected) return;
  const control = event.target;
  const message = $("classification-message");
  const path = selected.path;
  control.disabled = true;
  message.textContent = "Refreshing index…";
  message.classList.remove("error");
  try {
    await api("api/classification", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path, corpus: control.value || null }),
    });
    pendingIndex = "classification";
    poll();
  } catch (error) {
    if (selected?.path === path) {
      control.value = library?.overrides?.[path] || "";
      message.textContent = error.message;
      message.classList.add("error");
    }
    control.disabled = false;
  }
});

$("search-view").addEventListener("click", () => switchWorkspace(false));
$("dictionary-view").addEventListener("click", () => {
  switchWorkspace(true);
  searchDictionary();
  $("dictionary-query").focus();
});
$("dictionary-form").addEventListener("submit", event => {
  event.preventDefault();
  searchDictionary();
});
$("dictionary-mode").addEventListener("change", searchDictionary);
$("dictionary-query").addEventListener("input", event => {
  event.target.classList.toggle("tibetan", tibetan(event.target.value));
  dictionaryRequest?.abort();
  clearTimeout(dictionaryDebounce);
  dictionaryDebounce = setTimeout(searchDictionary, 280);
});

for (const scope of scopes) {
  scope.addEventListener("click", () => {
    switchWorkspace(false);
    currentScope = scope.dataset.scope;
    if (resultsView === "concordance") closeConcordanceSource();
    for (const other of scopes) other.setAttribute("aria-pressed", String(scope === other));
    renderResults();
  });
}

$("search-form").addEventListener("submit", event => { event.preventDefault(); search(); });
query.addEventListener("input", () => {
  query.classList.toggle("tibetan", tibetan(query.value));
  clearTimeout(debounce);
  debounce = setTimeout(search, 320);
});
for (const button of document.querySelectorAll("[data-mode]")) {
  button.addEventListener("click", () => {
    matchMode = button.dataset.mode;
    for (const other of document.querySelectorAll("[data-mode]")) {
      other.setAttribute("aria-pressed", String(button === other));
    }
    search();
  });
}
for (const button of resultViews) {
  button.addEventListener("click", () => {
    if (resultsView === button.dataset.resultsView) return;
    resultsView = button.dataset.resultsView;
    if (resultsView === "concordance") closeConcordanceSource();
    for (const other of resultViews) other.setAttribute("aria-pressed", String(button === other));
    renderResults();
  });
}
for (const button of contextControls) {
  button.addEventListener("click", () => {
    if (contextSide === button.dataset.context) return;
    contextSide = button.dataset.context;
    for (const other of contextControls) other.setAttribute("aria-pressed", String(button === other));
    renderResults();
  });
}
$("close-concordance-source").addEventListener("click", () => {
  const row = $("concordance-rows").querySelector('[aria-current="true"]');
  closeConcordanceSource();
  (row || contextControls.find(button => button.dataset.context === contextSide))?.focus();
});
$("sort").addEventListener("change", renderResults);
$("match-text").addEventListener("click", () => {
  const excerpt = $("continuous-excerpt");
  excerpt.hidden = !excerpt.hidden;
  $("match-text").setAttribute("aria-expanded", String(!excerpt.hidden));
  restoreNativeLookupTerm();
});
$("text-tab").addEventListener("click", () => showMatch(matchIndex, false));
$("scan-tab").addEventListener("click", () => showMatch(matchIndex, true));
$("previous-match").addEventListener("click", () => { showMatch(matchIndex - 1); $("preview").focus({ preventScroll: true }); });
$("next-match").addEventListener("click", () => { showMatch(matchIndex + 1); $("preview").focus({ preventScroll: true }); });
$("close-lookup").addEventListener("click", () => { closeLookup(); $("preview").focus({ preventScroll: true }); });
document.addEventListener("selectionchange", updateLookupTerm);
for (const service of ["steinert", "bdrc"]) {
  const button = $("lookup-" + service);
  // Mouse focus can collapse a text selection before the click reaches the button.
  button.addEventListener("mousedown", event => event.preventDefault());
  button.addEventListener("click", () => showLookup(service));
}
async function openCompanion(action) {
  const path = selected?.path;
  if (!path) return;
  const message = $("companion-status");
  message.hidden = true;
  try {
    const source = await api("api/ocr-companion?" + new URLSearchParams({ path }));
    if (selected?.path === path) native?.[action]?.postMessage(source.path);
  } catch (error) {
    if (selected?.path !== path) return;
    message.hidden = false;
    message.textContent = error.message;
  }
}
$("show-ocr-text").addEventListener("click", () => openCompanion("revealCompanion"));
$("edit-ocr-text").addEventListener("click", () => openCompanion("editCompanion"));
window.addEventListener("focus", refreshVisibleOcr);
$("open-source").addEventListener("click", () => { if (selected) native?.openSource?.postMessage(selected.path); });
window.addEventListener("keydown", event => {
  if (event.key === "Escape" && !$("lookup-panel").hidden && $("dictionary-workspace").hidden) {
    closeLookup();
    return;
  }
  if (event.key === "Enter" && !event.isComposing && selected && visibleOcrPage?.hit !== null && !$("preview").hidden && $("dictionary-workspace").hidden
    && !$("folders-dialog").open
    && (document.activeElement === document.body || document.activeElement?.closest("#preview"))
    && !event.target.closest?.("button, input, select, a, [contenteditable]")) {
    event.preventDefault();
    showMatch(matchIndex + 1);
    return;
  }
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
    event.preventDefault();
    const input = $("dictionary-workspace").hidden ? query : $("dictionary-query");
    input.focus();
    input.select();
  }
});

poll().then(renderResults);

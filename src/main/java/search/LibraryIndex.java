package search;

import io.bdrc.lucene.bo.TibetanAnalyzer;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;
import java.util.function.Consumer;
import org.apache.lucene.analysis.Analyzer;
import org.apache.lucene.analysis.LowerCaseFilter;
import org.apache.lucene.analysis.cjk.CJKBigramFilter;
import org.apache.lucene.analysis.cjk.CJKWidthFilter;
import org.apache.lucene.analysis.core.TypeTokenFilter;
import org.apache.lucene.analysis.miscellaneous.PerFieldAnalyzerWrapper;
import org.apache.lucene.analysis.ngram.NGramTokenizer;
import org.apache.lucene.analysis.standard.StandardTokenizer;
import org.apache.lucene.document.Document;
import org.apache.lucene.document.Field;
import org.apache.lucene.document.FieldType;
import org.apache.lucene.document.StoredField;
import org.apache.lucene.document.StringField;
import org.apache.lucene.index.DirectoryReader;
import org.apache.lucene.index.IndexOptions;
import org.apache.lucene.index.IndexWriter;
import org.apache.lucene.index.IndexWriterConfig;
import org.apache.lucene.index.ReaderUtil;
import org.apache.lucene.index.Term;
import org.apache.lucene.search.BooleanClause;
import org.apache.lucene.search.BooleanQuery;
import org.apache.lucene.search.IndexSearcher;
import org.apache.lucene.search.MatchAllDocsQuery;
import org.apache.lucene.search.Query;
import org.apache.lucene.search.ScoreMode;
import org.apache.lucene.search.TermQuery;
import org.apache.lucene.store.FSDirectory;
import org.apache.lucene.util.QueryBuilder;

final class LibraryIndex implements AutoCloseable {
    private static final String TIBETAN = "tibetan";
    private static final String GENERAL = "general";
    private static final String GRAM = "gram";
    private static final FieldType OFFSETS = new FieldType();
    private static final FieldType GRAMS = new FieldType();
    static {
        OFFSETS.setTokenized(true);
        OFFSETS.setIndexOptions(IndexOptions.DOCS_AND_FREQS_AND_POSITIONS_AND_OFFSETS);
        OFFSETS.freeze();
        GRAMS.setTokenized(true);
        GRAMS.setIndexOptions(IndexOptions.DOCS);
        GRAMS.setOmitNorms(true);
        GRAMS.freeze();
    }

    private final Analyzer tibetan = new TibetanAnalyzer(false, "", "", "unicode", null, null);
    private final Analyzer general = new Analyzer() {
        @Override protected TokenStreamComponents createComponents(String field) {
            var tokenizer = new StandardTokenizer();
            var normalized = new LowerCaseFilter(new CJKWidthFilter(tokenizer));
            int scripts = CJKBigramFilter.HAN | CJKBigramFilter.HIRAGANA | CJKBigramFilter.KATAKANA | CJKBigramFilter.HANGUL;
            var cjk = new CJKBigramFilter(normalized, scripts, true);
            return new TokenStreamComponents(tokenizer, new TypeTokenFilter(cjk, Set.of(CJKBigramFilter.DOUBLE_TYPE)));
        }
    };
    private final Analyzer grams = new Analyzer() {
        @Override protected TokenStreamComponents createComponents(String field) {
            return new TokenStreamComponents(new NGramTokenizer(3, 3));
        }
    };

    record Hit(Path path, String location, String before, String match, String after) {}
    record Problem(Path path, String reason) {}

    private final List<Path> needsOcr = new ArrayList<>();
    private final List<Problem> problems = new ArrayList<>();
    private final Path temporary;
    private FSDirectory directory;
    private DirectoryReader reader;
    private int indexedFiles;

    private LibraryIndex() throws IOException {
        temporary = Files.createTempDirectory("tibetan-search-index-");
    }

    static LibraryIndex build(List<Path> folders, Consumer<String> progress) throws IOException {
        LibraryIndex library = new LibraryIndex();
        try {
            library.index(folders, progress);
            return library;
        } catch (IOException | RuntimeException | Error failure) {
            try { library.close(); } catch (IOException cleanup) { failure.addSuppressed(cleanup); }
            throw failure;
        }
    }

    List<Path> needsOcr() { return List.copyOf(needsOcr); }
    List<Problem> problems() { return List.copyOf(problems); }
    int indexedFiles() { return indexedFiles; }

    private void index(List<Path> folders, Consumer<String> progress) throws IOException {
        TreeSet<Path> files = new TreeSet<>();
        for (Path folder : folders) {
            try (var tree = Files.walk(folder.toRealPath())) {
                tree.filter(path -> Documents.FORMATS.contains(Documents.extension(path)))
                    .filter(path -> Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS))
                    .filter(path -> !path.getFileName().toString().startsWith("~$"))
                    .forEach(files::add);
            } catch (IOException | UncheckedIOException failure) {
                problems.add(new Problem(folder, failure.getMessage()));
            }
        }
        Map<Path, Path> sidecars = new HashMap<>();
        for (Path file : files) {
            if (Documents.extension(file).equals("txt")) {
                sidecars.putIfAbsent(Documents.sidecarPath(file), file);
            }
        }

        directory = FSDirectory.open(temporary);
        try (var analyzer = new PerFieldAnalyzerWrapper(general, Map.of(TIBETAN, tibetan, GRAM, grams));
             var writer = new IndexWriter(directory, new IndexWriterConfig(analyzer))) {
            int number = 0;
            var paired = new java.util.HashSet<Path>();
            for (Path file : files) {
                if (Documents.extension(file).equals("pdf")) {
                    Path sidecar = sidecars.get(Documents.sidecarPath(file));
                    if (sidecar != null) paired.add(sidecar);
                }
            }
            for (Path file : files) {
                progress.accept("Indexing " + (++number) + " of " + files.size() + " · " + file.getFileName());
                if (paired.contains(file)) continue;
                String extension = Documents.extension(file);
                Path sidecar = extension.equals("pdf") ? sidecars.get(Documents.sidecarPath(file)) : null;
                List<Documents.Section> sections;
                try {
                    sections = Documents.read(file, sidecar);
                } catch (Exception failure) {
                    problems.add(new Problem(file, failure.getMessage()));
                    continue;
                }
                boolean hasText = false;
                for (var section : sections) {
                    if (section.text().isBlank()) continue;
                    hasText = true;
                    Document doc = new Document();
                    doc.add(new StoredField("path", file.toString()));
                    doc.add(new StoredField("location", section.location()));
                    doc.add(new StoredField("text", section.text()));
                    doc.add(new StringField("format", extension, Field.Store.NO));
                    doc.add(new Field(GRAM, section.text(), GRAMS));
                    if (hasScript(section.text(), "bo")) doc.add(new Field(TIBETAN, section.text(), OFFSETS));
                    doc.add(new Field(GENERAL, section.text(), OFFSETS));
                    writer.addDocument(doc);
                }
                if (hasText) indexedFiles++;
                else if (extension.equals("pdf") && sidecar == null) needsOcr.add(file);
                else problems.add(new Problem(file, "No searchable text"));
            }
        }
        reader = DirectoryReader.open(directory);
    }

    private static boolean hasScript(String value, String scope) {
        return value.codePoints().anyMatch(code -> {
            var script = Character.UnicodeScript.of(code);
            return switch (scope) {
                case "bo" -> script == Character.UnicodeScript.TIBETAN && Character.isLetterOrDigit(code);
                case "western" -> script == Character.UnicodeScript.LATIN;
                case "cjk" -> script == Character.UnicodeScript.HAN || script == Character.UnicodeScript.HIRAGANA
                    || script == Character.UnicodeScript.KATAKANA || script == Character.UnicodeScript.HANGUL;
                default -> false;
            };
        });
    }

    List<Hit> search(String phrase, boolean exact, String scope, String format) throws IOException {
        if (phrase.isBlank() || (!scope.isEmpty() && !hasScript(phrase, scope))) return List.of();
        boolean tibetanQuery = hasScript(phrase, "bo");
        String field = tibetanQuery ? TIBETAN : GENERAL;
        int length = phrase.codePointCount(0, phrase.length());
        Query content;
        if (exact) {
            content = length < 3 ? new MatchAllDocsQuery()
                : new TermQuery(new Term(GRAM, phrase.substring(0, phrase.offsetByCodePoints(0, 3))));
        } else {
            content = new QueryBuilder(tibetanQuery ? tibetan : general).createPhraseQuery(field, phrase);
        }
        if (content == null) return List.of();
        Query query = format.isEmpty() ? content : new BooleanQuery.Builder()
            .add(content, BooleanClause.Occur.MUST)
            .add(new TermQuery(new Term("format", format)), BooleanClause.Occur.FILTER).build();

        var searcher = new IndexSearcher(reader);
        var weight = exact ? null : searcher.createWeight(searcher.rewrite(content), ScoreMode.COMPLETE, 1f);
        var leaves = reader.leaves();
        var stored = searcher.storedFields();
        List<Hit> results = new ArrayList<>();
        org.apache.lucene.search.ScoreDoc after = null;
        while (results.size() < 200) {
            var page = searcher.searchAfter(after, query, 128).scoreDocs;
            if (page.length == 0) break;
            for (var score : page) {
                var document = stored.document(score.doc);
                String text = document.get("text");
                if (exact) {
                    int start = text.indexOf(phrase);
                    if (start >= 0) results.add(hit(document, text, start, start + phrase.length()));
                } else {
                    var leaf = leaves.get(ReaderUtil.subIndex(score.doc, leaves));
                    var match = weight.matches(leaf, score.doc - leaf.docBase);
                    if (match == null) continue;
                    var spans = match.getMatches(field);
                    while (spans != null && spans.next()) {
                        int start = spans.startOffset();
                        int end = spans.endOffset();
                        if (start < 0 || end <= start || end > text.length()) continue;
                        if (tibetanQuery && skipsTibetanBoundary(text, spans.getSubMatches())) continue;
                        results.add(hit(document, text, start, end));
                        break;
                    }
                }
                if (results.size() >= 200) break;
            }
            after = page[page.length - 1];
        }
        return results;
    }

    private static boolean skipsTibetanBoundary(String text, org.apache.lucene.search.MatchesIterator tokens)
        throws IOException {
        if (tokens == null) return false;
        int lastEnd = -1;
        while (tokens.next()) {
            int start = tokens.startOffset();
            if (lastEnd >= 0 && start > lastEnd) {
                boolean boundary = text.substring(lastEnd, start).codePoints()
                    .anyMatch(code -> code != '་' && code != '༌' && !Character.isWhitespace(code) && !Character.isSpaceChar(code));
                if (boundary) return true;
            }
            lastEnd = tokens.endOffset();
        }
        return false;
    }

    private static Hit hit(Document document, String text, int start, int end) {
        String location = document.get("location");
        if (location.equals("Text")) {
            int line = 1;
            for (int i = 0; i < start; i++) {
                if (text.charAt(i) == '\n' || (text.charAt(i) == '\r' && text.charAt(i + 1) != '\n')) line++;
            }
            location = "Line " + line;
        }
        int left = text.offsetByCodePoints(start, -Math.min(160, text.codePointCount(0, start)));
        int right = text.offsetByCodePoints(end, Math.min(220, text.codePointCount(end, text.length())));
        return new Hit(Path.of(document.get("path")), location,
            (left > 0 ? "…" : "") + text.substring(left, start),
            text.substring(start, end), text.substring(end, right) + (right < text.length() ? "…" : ""));
    }

    @Override public void close() throws IOException {
        try {
            if (reader != null) reader.close();
        } finally {
            try {
                if (directory != null) directory.close();
            } finally {
                tibetan.close();
                general.close();
                grams.close();
                try (var paths = Files.walk(temporary)) {
                    for (Path path : paths.sorted(Comparator.reverseOrder()).toList()) Files.deleteIfExists(path);
                }
            }
        }
    }
}

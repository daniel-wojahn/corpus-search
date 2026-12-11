package search;

import com.google.gson.Gson;
import io.bdrc.ewtsconverter.EwtsConverter;
import io.bdrc.lucene.bo.TibetanAnalyzer;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.apache.lucene.analysis.tokenattributes.CharTermAttribute;
import org.apache.lucene.analysis.tokenattributes.OffsetAttribute;

/** Local text extraction and BDRC analysis for the Rust index. */
public final class RustBridge {
    private static final Pattern WYLIE_UNIT = Pattern.compile("[\\p{L}\\p{M}0-9+'’^~.\\-]+");
    private static final Pattern DICTIONARY_WYLIE = Pattern.compile("\\{([^{}]+)\\}");
    private record Request(String action, String path, String sidecar, String text, String script, int page, String output, int start, List<List<String>> entries, String layout) {}
    private record Token(String term, int start, int end) {}
    private record Section(String location, String text, List<Token> tokens) {}
    private record Extraction(List<Section> sections, boolean tibetan, List<String> warnings) {}
    private record QueryAnalysis(List<Token> tokens, String alternate) {}
    private record Response(Object value, String error) {}

    private final TibetanAnalyzer unicode = new TibetanAnalyzer(false, "", "", "unicode", null, null);
    private final TibetanAnalyzer ewts = new TibetanAnalyzer(false, "", "", "ewts", null, null);

    private final EwtsConverter converter = new EwtsConverter();

    private RustBridge() throws Exception {}

    public static void main(String[] args) throws Exception {
        System.setProperty("java.awt.headless", "true");
        var gson = new Gson();
        // Preserve stdout for the protocol; text parsers may write diagnostics there.
        var protocol = System.out;
        System.setOut(System.err);
        var bridge = new RustBridge();
        try (var in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
             var out = new PrintWriter(protocol, true, StandardCharsets.UTF_8)) {
            for (String line; (line = in.readLine()) != null;) {
                try {
                    var request = gson.fromJson(line, Request.class);
                    out.println(gson.toJson(new Response(bridge.execute(request), null)));
                } catch (Exception failure) {
                    out.println(gson.toJson(new Response(null, failure.toString())));
                }
            }
        }
    }

    private Object execute(Request request) throws Exception {
        return switch (request.action) {
            case "to_wylie" -> converter.toWylie(request.text.replace('༌', '་'));
            case "dictionary_unicode" -> request.entries.stream()
                .map(entry -> List.of(dictionaryUnicode(entry.get(0)),
                    DICTIONARY_WYLIE.matcher(entry.get(1)).replaceAll(match -> {
                        String unicode = dictionaryUnicode(match.group(1));
                        return Matcher.quoteReplacement(unicode.isEmpty() ? match.group() : unicode);
                    })))
                .toList();
            case "analyze" -> {
                boolean wylie = "auto_wylie".equals(request.script);
                String input = request.text.replace('’', '\'');
                var warnings = new ArrayList<String>();
                String alternate = wylie ? converter.toUnicode(input, warnings, false)
                    : converter.toWylie(input.replace('༌', '་'));
                if (wylie && (!warnings.isEmpty()
                    || alternate.codePoints().anyMatch(c -> Character.isLetter(c)
                        && Character.UnicodeScript.of(c) != Character.UnicodeScript.TIBETAN))) {
                    yield new QueryAnalysis(List.of(), "");
                }
                yield new QueryAnalysis(analyze(request.text, wylie ? "wylie" : "unicode"), alternate);
            }
            case "extract" -> {
                Path path = Path.of(request.path);
                Path sidecar = request.sidecar == null ? null : Path.of(request.sidecar);
                var warnings = new ArrayList<String>();
                var sections = Documents.read(path, sidecar, warnings::add);
                boolean tibetan = "mixed".equals(request.script) && mostlyTibetan(sections);
                String script = "mixed".equals(request.script) ? (tibetan ? "unicode" : null) : request.script;
                var result = new ArrayList<Section>();
                for (var section : sections) {
                    var tokens = script == null ? List.<Token>of() : analyze(section.text(), script);
                    result.add(new Section(section.location(), section.text(), tokens));
                }
                yield new Extraction(result, tibetan, warnings);
            }
            case "pdf_hit" -> PdfPreview.hitBounds(Path.of(request.path), request.page, request.start, request.text);
            case "ocr_layer" -> OcrPdf.apply(Path.of(request.path), Path.of(request.layout),
                Path.of(request.output), request.page);
            case "ocr_scan" -> Documents.scanPageCount(Path.of(request.path));
            case "ocr_sidecar_page" -> Documents.ocrSidecarPage(Path.of(request.path), request.page);
            case "ocr_page" -> Documents.ocrPage(Path.of(request.path), request.page);
            case "render" -> PdfPreview.render(Path.of(request.path), request.page,
                Path.of(request.output), request.start, request.text);
            default -> throw new IllegalArgumentException("Unknown operation");
        };
    }

    private String dictionaryUnicode(String text) {
        String converted = converter.toUnicode(text.replace('’', '\'')).strip();
        boolean tibetan = converted.codePoints().anyMatch(c -> Character.isLetter(c)
            && Character.UnicodeScript.of(c) == Character.UnicodeScript.TIBETAN);
        boolean containsLatin = converted.codePoints().anyMatch(c ->
            Character.UnicodeScript.of(c) == Character.UnicodeScript.LATIN);
        return tibetan && !containsLatin ? converted : "";
    }

    private static boolean mostlyTibetan(List<Documents.Section> sections) {
        long tibetan = 0;
        long other = 0;
        for (var section : sections) {
            var characters = section.text().codePoints().iterator();
            while (characters.hasNext()) {
                int code = characters.nextInt();
                if (!Character.isLetter(code)) continue;
                if (Character.UnicodeScript.of(code) == Character.UnicodeScript.TIBETAN) tibetan++;
                else other++;
            }
        }
        // A quotation in a predominantly non-Tibetan source should stay in literature.
        return tibetan > other;
    }

    private List<Token> analyze(String text, String script) throws Exception {
        var result = new ArrayList<Token>();
        int[] offsets = byteOffsets(text);
        if ("wylie".equals(script)) {
            // Each Wylie syllable retains its source span even when the converted stack is shorter.
            var units = WYLIE_UNIT.matcher(text);
            while (units.find()) {
                try (var stream = ewts.tokenStream("text", units.group().replace('’', '\''))) {
                    var terms = stream.addAttribute(CharTermAttribute.class);
                    stream.reset();
                    while (stream.incrementToken()) {
                        result.add(new Token(terms.toString(), offsets[units.start()], offsets[units.end()]));
                    }
                    stream.end();
                }
            }
        } else {
            try (var stream = unicode.tokenStream("text", text)) {
                var terms = stream.addAttribute(CharTermAttribute.class);
                var span = stream.addAttribute(OffsetAttribute.class);
                stream.reset();
                while (stream.incrementToken()) {
                    if (span.startOffset() < span.endOffset() && span.endOffset() <= text.length()) {
                        result.add(new Token(terms.toString(), offsets[span.startOffset()], offsets[span.endOffset()]));
                    }
                }
                stream.end();
            }
        }
        return result;
    }

    private static int[] byteOffsets(String text) {
        int[] result = new int[text.length() + 1];
        int bytes = 0;
        for (int i = 0; i < text.length();) {
            int code = text.codePointAt(i);
            result[i++] = bytes;
            if (Character.isSupplementaryCodePoint(code)) result[i++] = bytes;
            bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
        }
        result[text.length()] = bytes;
        return result;
    }
}

package search;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.Charset;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.TreeMap;
import java.util.function.Consumer;
import java.util.regex.Pattern;
import org.apache.pdfbox.Loader;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.text.PDFTextStripper;
import org.apache.poi.ss.usermodel.DataFormatter;
import org.apache.poi.ss.usermodel.WorkbookFactory;
import org.apache.tika.metadata.Metadata;
import org.apache.tika.parser.ParseContext;
import org.apache.tika.parser.epub.EpubParser;
import org.apache.tika.parser.microsoft.OfficeParser;
import org.apache.tika.parser.microsoft.ooxml.OOXMLParser;
import org.apache.tika.sax.BodyContentHandler;

final class Documents {
    static final Set<String> FORMATS = Set.of("txt", "pdf", "epub", "doc", "docx", "xls", "xlsx");
    private static final Pattern PAGE_MARKER = Pattern.compile("(?m)^---Page ([1-9][0-9]*)---[ \\t]*\\R");

    record Section(String location, String text) {}

    static String extension(Path file) {
        String name = file.getFileName().toString();
        int dot = name.lastIndexOf('.');
        return dot < 0 ? "" : name.substring(dot + 1).toLowerCase(Locale.ROOT);
    }

    static String stem(Path file) {
        String name = file.getFileName().toString();
        return name.substring(0, name.lastIndexOf('.'));
    }

    static Path sidecarPath(Path pdf) {
        return pdf.resolveSibling(stem(pdf) + ".txt");
    }

    static List<Section> read(Path file, Path sidecar) throws Exception {
        return read(file, sidecar, ignored -> {});
    }

    static List<Section> read(Path file, Path sidecar, Consumer<String> warning) throws Exception {
        return switch (extension(file)) {
            case "txt" -> List.of(new Section("Text", readText(file)));
            case "pdf" -> readPdf(file, sidecar, warning);
            case "xls", "xlsx" -> readWorkbook(file);
            default -> readDocument(file);
        };
    }

    private static String readText(Path path) throws IOException {
        byte[] bytes = Files.readAllBytes(path);
        if (bytes.length >= 2 && ((bytes[0] == -1 && bytes[1] == -2) || (bytes[0] == -2 && bytes[1] == -1))) {
            return StandardCharsets.UTF_16.newDecoder().decode(ByteBuffer.wrap(bytes)).toString();
        }
        try {
            String text = StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString();
            return text.startsWith("\uFEFF") ? text.substring(1) : text;
        } catch (CharacterCodingException failure) {
            boolean carriageReturn = false;
            boolean lineFeed = false;
            for (byte value : bytes) {
                if ((value >= 0 && value < 32 && value != '\r' && value != '\n' && value != '\t' && value != '\f')
                        || value == 127) {
                    throw new IOException("This file is not a supported plain-text document.", failure);
                }
                carriageReturn |= value == '\r';
                lineFeed |= value == '\n';
            }
            Charset legacy = Charset.forName(carriageReturn && !lineFeed ? "x-MacRoman" : "windows-1252");
            return new String(bytes, legacy);
        }
    }

    static Path ocrCompanion(Path path) throws IOException {
        String base = stem(path);
        try (var siblings = Files.list(path.getParent())) {
            return siblings.filter(file -> extension(file).equals("txt")
                    && stem(file).equals(base) && Files.isRegularFile(file, java.nio.file.LinkOption.NOFOLLOW_LINKS))
                .sorted().findFirst().orElseThrow(() -> new IOException("The companion OCR text is unavailable."));
        }
    }

    static String ocrPage(Path path, int page) throws IOException {
        return ocrSidecarPage(ocrCompanion(path), page);
    }

    static String ocrSidecarPage(Path sidecar, int page) throws IOException {
        String location = "OCR · Page " + page;
        return readSidecar(sidecar).stream().filter(section -> section.location().equals(location))
            .map(Section::text).findFirst().orElseThrow(() -> new IOException("The OCR page is unavailable."));
    }

    private static List<Section> readSidecar(Path sidecar) throws IOException {
        String text = readText(sidecar);
        var markers = PAGE_MARKER.matcher(text);
        List<Section> pages = new ArrayList<>();
        String page = null;
        int start = 0;
        while (markers.find()) {
            if (page != null) pages.add(new Section("OCR · Page " + page, text.substring(start, markers.start())));
            page = markers.group(1);
            start = markers.end();
        }
        if (page == null) return List.of(new Section("OCR text", text));
        pages.add(new Section("OCR · Page " + page, text.substring(start)));
        return pages;
    }

    private static List<Section> readPdf(Path path, Path sidecar, Consumer<String> warning) throws IOException {
        PDDocument loaded;
        try {
            loaded = Loader.loadPDF(path.toFile());
        } catch (IOException failure) {
            if (sidecar == null) throw new IOException("PDF could not be opened. Check that the file is a complete PDF.", failure);
            warning.accept("Could not verify the PDF page numbers. Indexed companion OCR as unlinked text.");
            return readSidecar(sidecar).stream().map(section -> new Section("OCR text", section.text())).toList();
        }
        try (var pdf = loaded) {
            var pages = new TreeMap<Integer, Section>();
            if (pdf.getCurrentAccessPermission().canExtractContent()) {
                pages = embeddedPages(pdf);
            } else if (sidecar == null) {
                throw new IOException("This PDF restricts text extraction. Add a companion TXT or use a copy that permits extraction.");
            }
            if (sidecar == null) return List.copyOf(pages.values());

            List<Section> ocr;
            try {
                ocr = readSidecar(sidecar);
            } catch (IOException failure) {
                if (pages.isEmpty()) throw failure;
                warning.accept("Could not read the companion OCR. Indexed embedded PDF text.");
                return List.copyOf(pages.values());
            }
            if (ocr.size() == 1 && ocr.getFirst().location().equals("OCR text")) {
                return pages.isEmpty() ? ocr : List.copyOf(pages.values());
            }
            for (var section : ocr) {
                int number;
                try {
                    number = Integer.parseInt(section.location().substring("OCR · Page ".length()));
                } catch (NumberFormatException invalid) {
                    number = -1;
                }
                if (number < 1 || number > pdf.getNumberOfPages()) {
                    warning.accept("Ignored companion " + section.location() + " outside the PDF’s page range.");
                } else {
                    pages.putIfAbsent(number, section);
                }
            }
            return List.copyOf(pages.values());
        }
    }

    static int scanPageCount(Path path) throws IOException {
        try (var pdf = Loader.loadPDF(path.toFile())) {
            if (!pdf.getCurrentAccessPermission().canExtractContent()) {
                throw new IOException("This PDF is protected against text extraction.");
            }
            if (!embeddedPages(pdf).isEmpty()) {
                throw new IOException("This PDF has embedded text. Refresh the index before requesting OCR.");
            }
            return pdf.getNumberOfPages();
        }
    }

    private static TreeMap<Integer, Section> embeddedPages(PDDocument pdf) throws IOException {
        var pages = new TreeMap<Integer, Section>();
        var stripper = new PDFTextStripper() {
            @Override protected void writePage() throws IOException {
                var previous = output;
                var page = new java.io.StringWriter();
                output = page;
                try {
                    super.writePage();
                } finally {
                    output = previous;
                }
                String text = page.toString();
                if (text.codePoints().anyMatch(Character::isLetterOrDigit)) {
                    int number = getCurrentPageNo();
                    pages.put(number, new Section("Page " + number, text));
                }
            }
        };
        stripper.setSortByPosition(true);
        stripper.writeText(pdf, java.io.Writer.nullWriter());
        return pages;
    }

    private static List<Section> readWorkbook(Path path) throws IOException {
        List<Section> cells = new ArrayList<>();
        try (var workbook = WorkbookFactory.create(path.toFile(), null, true)) {
            var format = new DataFormatter();
            format.setUseCachedValuesForFormulaCells(true);
            for (var sheet : workbook) {
                for (var row : sheet) {
                    for (var cell : row) {
                        String value = format.formatCellValue(cell);
                        if (!value.isBlank()) cells.add(new Section(sheet.getSheetName() + " · " + cell.getAddress(), value));
                    }
                }
            }
        }
        return cells;
    }

    private static List<Section> readDocument(Path path) throws Exception {
        var parser = switch (extension(path)) {
            case "epub" -> new EpubParser();
            case "doc" -> new OfficeParser();
            case "docx" -> new OOXMLParser();
            default -> throw new IllegalArgumentException("Unsupported format");
        };
        var body = new BodyContentHandler(16_000_000);
        var context = new ParseContext();
        context.set(org.apache.tika.extractor.EmbeddedDocumentExtractor.class,
            new org.apache.tika.extractor.EmbeddedDocumentExtractor() {
                @Override public boolean shouldParseEmbedded(Metadata metadata) { return false; }
                @Override public void parseEmbedded(InputStream stream, org.xml.sax.ContentHandler handler,
                                                    Metadata metadata, boolean outputHtml) {}
            });
        try (var stream = Files.newInputStream(path)) {
            parser.parse(stream, body, new Metadata(), context);
        }
        return List.of(new Section("Extracted text", body.toString()));
    }
}

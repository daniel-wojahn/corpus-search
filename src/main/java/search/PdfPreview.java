package search;

import java.awt.Color;
import java.awt.geom.AffineTransform;
import java.awt.geom.Rectangle2D;
import java.io.IOException;
import java.io.StringWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import javax.imageio.ImageIO;
import org.apache.pdfbox.Loader;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.rendering.PDFRenderer;
import org.apache.pdfbox.text.PDFTextStripper;
import org.apache.pdfbox.text.TextPosition;

final class PdfPreview {
    record Rendered(Float top, String source) {}
    record Geometry(List<double[]> bounds, String source) {}
    private record Matches(String source, List<TextPosition> glyphs) {}
    private record Glyph(int start, int end, TextPosition position) {}

    static Geometry hitBounds(Path path, int page, int start, String match) throws IOException {
        try (var pdf = Loader.loadPDF(path.toFile())) {
            if (page > pdf.getNumberOfPages()) return new Geometry(List.of(), null);
            validatePage(pdf, page);
            var crop = pdf.getPage(page - 1).getCropBox();
            var rectangles = new ArrayList<Rectangle2D>();
            var matches = matchingGlyphs(pdf, page, start, match);
            for (var glyph : matches.glyphs()) {
                var matrix = glyph.getTextMatrix();
                var toPage = AffineTransform.getTranslateInstance(
                    matrix.getTranslateX() + crop.getLowerLeftX(),
                    matrix.getTranslateY() + crop.getLowerLeftY());
                toPage.rotate(Math.toRadians(glyph.getDir()));
                var rect = toPage.createTransformedShape(new Rectangle2D.Float(
                    0, -1.5f, glyph.getWidthDirAdj(), glyph.getHeightDir() + 1.5f)).getBounds2D();
                if (rect.isEmpty()) continue;
                if (!rectangles.isEmpty()) {
                    var previous = rectangles.get(rectangles.size() - 1);
                    boolean horizontal = Math.abs(previous.getMinY() - rect.getMinY()) < 2
                        && Math.abs(previous.getMaxX() - rect.getMinX()) < 5;
                    boolean vertical = Math.abs(previous.getMinX() - rect.getMinX()) < 2
                        && Math.abs(previous.getMaxY() - rect.getMinY()) < 5;
                    if (horizontal || vertical) {
                        rectangles.set(rectangles.size() - 1, previous.createUnion(rect));
                        continue;
                    }
                }
                rectangles.add(rect);
            }
            var bounds = rectangles.stream().map(rect ->
                new double[] { rect.getX(), rect.getY(), rect.getWidth(), rect.getHeight() }).toList();
            return new Geometry(bounds, matches.source());
        }
    }

    static Rendered render(Path path, int page, Path output, int start, String match) throws IOException {
        try (var pdf = Loader.loadPDF(path.toFile())) {
            if (match != null && page > pdf.getNumberOfPages()) return new Rendered(null, null);
            validatePage(pdf, page);
            var box = pdf.getPage(page - 1).getCropBox();
            float scale = Math.min(1.7f, 1600f / Math.max(box.getWidth(), box.getHeight()));
            var image = new PDFRenderer(pdf).renderImage(page - 1, scale);
            Float top = null;
            try {
                var matches = matchingGlyphs(pdf, page, start, match);
                if (!matches.glyphs().isEmpty()) {
                    var graphics = image.createGraphics();
                    try {
                        graphics.setColor(new Color(255, 222, 28, 105));
                        for (var pos : matches.glyphs()) {
                            float x = scale * pos.getX();
                            float y = scale * (pos.getY() - pos.getHeight());
                            if (top == null) top = Math.max(0f, Math.min(1f, y / image.getHeight()));
                            graphics.fill(new Rectangle2D.Float(x, y, scale * pos.getWidth(),
                                scale * (pos.getHeight() + 1.5f)));
                        }
                    } finally {
                        graphics.dispose();
                    }
                }
                try (var stream = Files.newOutputStream(output)) {
                    ImageIO.write(image, "png", stream);
                }
                return new Rendered(top, matches.source());
            } finally {
                image.flush();
            }
        }
    }

    private static void validatePage(PDDocument pdf, int page) {
        if (page < 1 || page > pdf.getNumberOfPages()) {
            throw new IllegalArgumentException("The selected PDF page is out of range.");
        }
    }

    private static Matches matchingGlyphs(PDDocument pdf, int page, int start, String match) throws IOException {
        if (match == null || match.isEmpty() || !pdf.getCurrentAccessPermission().canExtractContent()) {
            return new Matches(null, List.of());
        }
        var text = new StringWriter();
        var glyphs = new ArrayList<Glyph>();
        var stripper = new PDFTextStripper() {
            @Override protected void writeString(String line, List<TextPosition> positions) throws IOException {
                int offset = text.getBuffer().length();
                int cursor = 0;
                for (var position : positions) {
                    String glyph = position.getUnicode();
                    if (glyph == null || glyph.isEmpty()) continue;
                    int at = line.indexOf(glyph, cursor);
                    if (at < 0) continue;
                    cursor = at + glyph.length();
                    glyphs.add(new Glyph(offset + at, offset + cursor, position));
                }
                super.writeString(line, positions);
            }
        };
        stripper.setSortByPosition(true);
        stripper.setStartPage(page);
        stripper.setEndPage(page);
        stripper.writeText(pdf, text);
        String source = text.toString();
        int from = utf16Offset(source, start);
        if (from < 0 || !source.startsWith(match, from)) return new Matches(source, List.of());
        int end = from + match.length();
        return new Matches(source, glyphs.stream().filter(glyph -> glyph.end > from && glyph.start < end)
            .map(Glyph::position).toList());
    }

    private static int utf16Offset(String text, int bytes) {
        for (int i = 0; i < text.length() && bytes > 0;) {
            int code = text.codePointAt(i);
            i += Character.charCount(code);
            bytes -= code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
            if (bytes == 0) return i;
        }
        return bytes == 0 ? 0 : -1;
    }
}

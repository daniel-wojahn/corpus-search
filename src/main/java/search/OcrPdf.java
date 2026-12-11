package search;

import com.google.gson.Gson;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import org.apache.pdfbox.Loader;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.pdmodel.PDPageContentStream;
import org.apache.pdfbox.pdmodel.font.PDType0Font;
import org.apache.pdfbox.pdmodel.graphics.state.RenderingMode;
import org.apache.pdfbox.util.Matrix;

final class OcrPdf {
    private static final Path FONT = Path.of("/System/Library/Fonts/Supplemental/Arial Unicode.ttf");
    private record Region(String text, float x, float y, float w, float h, boolean vertical, Run[] runs) {}
    private record Run(String text, float x, float w) {
        boolean valid() { return text != null && !text.isEmpty() && x >= 0 && w > 0 && x + w <= 1.001; }
    }

    static int apply(Path scan, Path layout, Path output, int expectedPages) throws IOException {
        Region[][] pages;
        try (var reader = Files.newBufferedReader(layout)) {
            pages = new Gson().fromJson(reader, Region[][].class);
        }
        try (var pdf = Loader.loadPDF(scan.toFile())) {
            if (pages == null || pages.length != expectedPages || pdf.getNumberOfPages() != expectedPages) {
                throw new IOException("OCR returned the wrong number of pages.");
            }
            if (pdf.isEncrypted()) throw new IOException("This PDF is encrypted.");
            var font = PDType0Font.load(pdf, FONT.toFile());
            float capHeight = font.getFontDescriptor().getCapHeight() / 1000;
            int regions = 0;
            for (int i = 0; i < pages.length; i++) {
                if (pages[i] == null) throw new IOException("OCR omitted a page.");
                if (pages[i].length == 0) continue;
                var page = pdf.getPage(i);
                var box = page.getCropBox();
                int rotation = Math.floorMod(page.getRotation(), 360);
                boolean swapped = rotation == 90 || rotation == 270;
                float width = swapped ? box.getHeight() : box.getWidth();
                float height = swapped ? box.getWidth() : box.getHeight();
                float originX = rotation == 90 || rotation == 180 ? box.getUpperRightX() : box.getLowerLeftX();
                float originY = rotation == 180 || rotation == 270 ? box.getUpperRightY() : box.getLowerLeftY();
                try (var layer = new PDPageContentStream(pdf, page, PDPageContentStream.AppendMode.APPEND, true, true)) {
                    layer.transform(Matrix.getRotateInstance(Math.toRadians(rotation), originX, originY));
                    layer.beginText();
                    layer.setFont(font, 1);
                    layer.setRenderingMode(RenderingMode.NEITHER);
                    for (var region : pages[i]) {
                        if (region == null || region.text == null || !valid(region)) continue;
                        String value = encodable(font, region.text);
                        if (!value.codePoints().anyMatch(Character::isLetterOrDigit)) continue;
                        float advance = font.getStringWidth(value) / 1000;
                        if (!(advance > 0)) continue;
                        float x = region.x * width;
                        float top = (1 - region.y) * height;
                        float w = region.w * width;
                        float h = region.h * height;
                        if (region.vertical) {
                            layer.setTextMatrix(new Matrix(0, -h / advance, w, 0, x + 0.18f * w, top));
                            layer.showText(value);
                        } else if (region.runs != null && Arrays.stream(region.runs).allMatch(Run::valid)) {
                            for (var run : region.runs) {
                                String text = run.text.equals(" ") ? " " : encodable(font, run.text);
                                float unitWidth = font.getStringWidth(text) / 1000;
                                if (!(unitWidth > 0)) continue;
                                layer.setTextMatrix(new Matrix(run.w * width / unitWidth, 0, 0,
                                    h / capHeight, run.x * width, top - h));
                                layer.showText(text);
                            }
                        } else {
                            layer.setTextMatrix(new Matrix(w / advance, 0, 0, h, x, top - 0.82f * h));
                            layer.showText(value);
                        }
                        regions++;
                    }
                    layer.endText();
                }
            }
            if (regions == 0) throw new IOException("OCR returned no searchable text with page coordinates.");
            pdf.save(output.toFile());
            return regions;
        }
    }

    private static boolean valid(Region r) {
        return r.x >= 0 && r.y >= 0 && r.w > 0 && r.h > 0 && r.x + r.w <= 1.001 && r.y + r.h <= 1.001;
    }

    private static String encodable(PDType0Font font, String text) throws IOException {
        String line = text.strip().replaceAll("\\s+", " ");
        try {
            font.encode(line);
            return line;
        } catch (IllegalArgumentException unsupported) {
            var value = new StringBuilder();
            for (int start = 0; start < line.length();) {
                int end = line.offsetByCodePoints(start, 1);
                String glyph = line.substring(start, end);
                try {
                    font.encode(glyph);
                    value.append(glyph);
                } catch (IllegalArgumentException noGlyph) {
                    value.append(' ');
                }
                start = end;
            }
            return value.toString();
        }
    }
}

package search;

import static org.junit.jupiter.api.Assertions.*;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.pdmodel.PDPage;
import org.apache.pdfbox.pdmodel.PDPageContentStream;
import org.apache.pdfbox.pdmodel.font.PDType1Font;
import org.apache.pdfbox.pdmodel.font.Standard14Fonts;
import org.apache.poi.hssf.usermodel.HSSFWorkbook;
import org.apache.poi.xssf.usermodel.XSSFWorkbook;
import org.apache.poi.xwpf.usermodel.XWPFDocument;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class FileFormatsTest {
    @TempDir Path folder;

    @Test void separatesScansFromSearchablePdfPages() throws Exception {
        Path scan = folder.resolve("scan.pdf");
        try (var pdf = new PDDocument()) {
            pdf.addPage(new PDPage());
            pdf.save(scan.toFile());
        }
        try (var pdf = new PDDocument()) {
            pdf.addPage(new PDPage());
            var page = new PDPage();
            pdf.addPage(page);
            try (var stream = new PDPageContentStream(pdf, page)) {
                stream.beginText();
                stream.setFont(new PDType1Font(Standard14Fonts.FontName.HELVETICA), 12);
                stream.newLineAtOffset(20, 700);
                stream.showText("Manuscript catalogue");
                stream.endText();
            }
            pdf.save(folder.resolve("article.pdf").toFile());
        }
        try (var index = LibraryIndex.build(List.of(folder), ignored -> {})) {
            assertEquals(List.of(scan.toRealPath()), index.needsOcr());
            assertEquals("Page 2", index.search("Manuscript catalogue", true, "", "pdf").getFirst().location());
        }
    }

    @Test void indexesOfficeAndEbookContent() throws Exception {
        String phrase = "བོད་ཡིག";
        try (var word = new XWPFDocument(); var output = Files.newOutputStream(folder.resolve("notes.docx"))) {
            word.createParagraph().createRun().setText(phrase);
            word.write(output);
        }
        for (String extension : List.of("xls", "xlsx")) {
            try (var book = extension.equals("xls") ? new HSSFWorkbook() : new XSSFWorkbook();
                 var output = Files.newOutputStream(folder.resolve("inventory." + extension))) {
                book.createSheet("Catalogue").createRow(2).createCell(1).setCellValue(phrase);
                book.write(output);
            }
        }
        try (var zip = new ZipOutputStream(Files.newOutputStream(folder.resolve("book.epub")))) {
            add(zip, "mimetype", "application/epub+zip");
            add(zip, "META-INF/container.xml", """
                <container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
                <rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles>
                </container>""");
            add(zip, "package.opf", """
                <package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
                  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:identifier id="id">test</dc:identifier><dc:title>Test</dc:title>
                    <dc:language>bo</dc:language></metadata>
                  <manifest><item id="c" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest>
                  <spine><itemref idref="c"/></spine>
                </package>""");
            add(zip, "chapter.xhtml", "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Test</title></head><body><p>" + phrase + "</p></body></html>");
        }
        try (var index = LibraryIndex.build(List.of(folder), ignored -> {})) {
            assertEquals(List.of(), index.problems());
            assertEquals(4, index.search(phrase, false, "bo", "").size());
            assertEquals("Catalogue · B3", index.search(phrase, true, "", "xls").getFirst().location());
            assertEquals("Catalogue · B3", index.search(phrase, true, "", "xlsx").getFirst().location());
        }
    }

    @Test void decodesLegacyPlainTextAndPdfCompanions() throws Exception {
        Path windows = folder.resolve("Windows.txt");
        Files.write(windows, "Café\n".getBytes(java.nio.charset.Charset.forName("windows-1252")));
        assertEquals("Café\n", Documents.read(windows, null).getFirst().text());

        Path pdf = folder.resolve("Mac.pdf");
        try (var document = new PDDocument()) {
            document.addPage(new PDPage());
            document.save(pdf.toFile());
        }
        Path mac = folder.resolve("Mac.txt");
        Files.write(mac, "---Page 1---\rÉdition\r".getBytes(java.nio.charset.Charset.forName("x-MacRoman")));
        var extracted = Documents.read(pdf, mac).getFirst();
        assertEquals("OCR · Page 1", extracted.location());
        assertEquals("Édition\r", extracted.text());
        assertEquals(extracted.text(), Documents.ocrPage(pdf, 1));
    }

    private static void add(ZipOutputStream zip, String path, String content) throws Exception {
        zip.putNextEntry(new ZipEntry(path));
        zip.write(content.getBytes(StandardCharsets.UTF_8));
        zip.closeEntry();
    }
}

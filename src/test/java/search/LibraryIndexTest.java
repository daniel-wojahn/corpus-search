package search;

import static org.junit.jupiter.api.Assertions.*;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class LibraryIndexTest {
    @TempDir Path folder;

    @Test void linksYigdzinTextToItsPdfAndPreservesPageAndHighlight() throws Exception {
        Path original = folder.resolve("scan.pdf");
        try (var document = new org.apache.pdfbox.pdmodel.PDDocument()) {
            document.addPage(new org.apache.pdfbox.pdmodel.PDPage());
            document.addPage(new org.apache.pdfbox.pdmodel.PDPage());
            document.save(original.toFile());
        }
        Path pdf = original.toRealPath();
        Files.writeString(folder.resolve("scan.txt"), "---Page 1---\n\n---Page 2---\nའདི་བོད༌\nཡིག་ཡིན།\n");
        Files.writeString(folder.resolve("written.txt"), "འདི་བོད་ཡིག་ཡིན།");
        try (var index = LibraryIndex.build(List.of(folder), ignored -> {})) {
            var flexible = index.search("བོད་ཡིག", false, "bo", "");
            assertEquals(2, flexible.size());
            var scan = flexible.stream().filter(hit -> hit.path().equals(pdf)).findFirst().orElseThrow();
            assertEquals("OCR · Page 2", scan.location());
            assertEquals("བོད༌\nཡིག", scan.match());
            var exact = index.search("བོད་ཡིག", true, "bo", "");
            assertEquals(List.of("written.txt"), exact.stream().map(hit -> hit.path().getFileName().toString()).toList());
        }
    }

    @Test void findsWesternAndCjkPhrasesAndSingleCharacters() throws Exception {
        Files.writeString(folder.resolve("mixed.txt"), "Catalogue des MANUSCRITS\n手稿目录\n写本目録\n필사본 목록");
        try (var index = LibraryIndex.build(List.of(folder), ignored -> {})) {
            assertEquals("MANUSCRITS", index.search("manuscrits", false, "western", "").getFirst().match());
            assertTrue(index.search("manuscrits", true, "western", "").isEmpty());
            assertEquals("手", index.search("手", false, "cjk", "").getFirst().match());
            assertEquals("稿目", index.search("稿目", false, "cjk", "").getFirst().match());
            assertEquals("写本目録", index.search("写本目録", false, "cjk", "").getFirst().match());
            assertEquals("필사본 목록", index.search("필사본 목록", false, "cjk", "").getFirst().match());
        }
    }
}

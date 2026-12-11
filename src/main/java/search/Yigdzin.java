package search;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.util.ArrayDeque;
import java.util.Objects;
import java.util.function.Consumer;

final class Yigdzin {
    static Path run(Path script, Path pdf, Consumer<String> progress) throws IOException, InterruptedException {
        Path output = Documents.sidecarPath(pdf);
        if (Files.exists(output, LinkOption.NOFOLLOW_LINKS)) throw new FileAlreadyExistsException(output.toString());
        if (!Files.isRegularFile(script) || !Files.isReadable(script)) throw new IOException("Choose a readable ocr.sh script.");
        if (!Files.isWritable(output.getParent())) throw new IOException("Cannot save the OCR text in " + output.getParent());

        var before = Files.readAttributes(pdf, BasicFileAttributes.class);
        Path temporary = Files.createTempDirectory("yigdzin-search-");
        Path staged = temporary.resolve(pdf.getFileName());
        Path recognized = Documents.sidecarPath(staged);
        try {
            progress.accept("Preparing " + pdf.getFileName());
            Files.copy(pdf, staged);
            var process = new ProcessBuilder("/bin/sh", script.toAbsolutePath().toString(), staged.toString())
                .directory(script.toAbsolutePath().getParent().toFile())
                .redirectErrorStream(true).start();
            var tail = new ArrayDeque<String>();
            try (var log = new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
                for (String line; (line = log.readLine()) != null;) {
                    if (line.isBlank()) continue;
                    if (tail.size() == 8) tail.removeFirst();
                    tail.addLast(line);
                    progress.accept(line);
                }
                int status = process.waitFor();
                if (status != 0) throw new IOException("Yigdzin exited with status " + status + "\n" + String.join("\n", tail));
            } finally {
                if (process.isAlive()) process.destroy();
            }
            if (!Files.isRegularFile(recognized, LinkOption.NOFOLLOW_LINKS) || Files.size(recognized) == 0) {
                throw new IOException("Yigdzin did not produce an OCR text file.");
            }
            var after = Files.readAttributes(pdf, BasicFileAttributes.class);
            if (before.size() != after.size() || !before.lastModifiedTime().equals(after.lastModifiedTime())
                || !Objects.equals(before.fileKey(), after.fileKey())) {
                throw new IOException("The PDF changed while OCR was running.");
            }
            // The input is fully staged before publication. Files.copy fails if a sidecar appeared meanwhile.
            Files.copy(recognized, output);
            return output;
        } finally {
            Files.deleteIfExists(recognized);
            Files.deleteIfExists(staged);
            Files.deleteIfExists(temporary);
        }
    }
}

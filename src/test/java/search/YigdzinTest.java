package search;

import static org.junit.jupiter.api.Assertions.*;

import java.nio.file.Files;
import java.nio.file.Path;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class YigdzinTest {
    @TempDir Path folder;

    @Test void importsCompletedSidecarAndRefusesToOverwriteIt() throws Exception {
        Path pdf = Files.writeString(folder.resolve("scan with spaces.pdf"), "dummy bytes");
        Path script = Files.writeString(folder.resolve("ocr tool.sh"),
            "set -eu\ntest -f \"$1\"\nprintf '%s\\n' '---Page 1---' 'བོད་ཡིག' > \"${1%.*}.txt\"\n");
        Path result = Yigdzin.run(script, pdf, ignored -> {});
        assertEquals(folder.resolve("scan with spaces.txt"), result);
        assertEquals("---Page 1---\nབོད་ཡིག\n", Files.readString(result));
        assertThrows(java.nio.file.FileAlreadyExistsException.class, () -> Yigdzin.run(script, pdf, ignored -> {}));
    }

    @Test void leavesNoSidecarWhenRunnerFails() throws Exception {
        Path pdf = Files.writeString(folder.resolve("scan.pdf"), "dummy bytes");
        Path script = Files.writeString(folder.resolve("ocr.sh"), "printf bad > \"${1%.*}.txt\"\nexit 1\n");
        assertThrows(java.io.IOException.class, () -> Yigdzin.run(script, pdf, ignored -> {}));
        assertFalse(Files.exists(folder.resolve("scan.txt")));
    }
}

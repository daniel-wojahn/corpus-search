package search;

import java.awt.BorderLayout;
import java.awt.Color;
import java.awt.Desktop;
import java.awt.Dimension;
import java.awt.FileDialog;
import java.awt.FlowLayout;
import java.awt.Font;
import java.awt.event.WindowAdapter;
import java.awt.event.WindowEvent;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.prefs.Preferences;
import javax.swing.*;
import javax.swing.event.DocumentEvent;
import javax.swing.event.DocumentListener;
import javax.swing.text.SimpleAttributeSet;
import javax.swing.text.StyleConstants;

public final class SearchApp {
    private static final String TITLE = "Tibetan Document Search";
    private static final String[] SCOPES = {"", "bo", "western", "cjk"};

    private final JFrame window = new JFrame(TITLE);
    private final Preferences preferences = Preferences.userNodeForPackage(SearchApp.class);
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final List<Path> folders = new ArrayList<>();
    private final JTextField phrase = new JTextField();
    private final JToggleButton exact = new JToggleButton("Exact");
    private final JToggleButton flexible = new JToggleButton("Flexible", true);
    private final JComboBox<String> language = new JComboBox<>(new String[]{"All languages", "Tibetan", "Western", "CJK"});
    private final JComboBox<String> format = new JComboBox<>(new String[]{"All formats", "EPUB", "PDF", "TXT", "DOC", "DOCX", "XLS", "XLSX"});
    private final JButton manage = new JButton("Folders…");
    private final JButton rebuild = new JButton("Reindex");
    private final JLabel status = new JLabel("Add a folder to start.");
    private final JLabel progress = new JLabel(" ");
    private final JLabel heading = new JLabel("Search your folders");
    private final JLabel location = new JLabel(" ");
    private final JButton open = new JButton("Open File");
    private final JTextPane preview = new JTextPane();
    private final DefaultListModel<LibraryIndex.Hit> hits = new DefaultListModel<>();
    private final JList<LibraryIndex.Hit> results = new JList<>(hits);
    private final DefaultListModel<Path> scans = new DefaultListModel<>();
    private final JList<Path> needsOcr = new JList<>(scans);
    private final DefaultListModel<LibraryIndex.Problem> problems = new DefaultListModel<>();
    private final JTabbedPane tabs = new JTabbedPane();
    private final JButton runOcr = new JButton("Run Yigdzin OCR…");
    private final Timer debounce = new Timer(240, event -> search());
    private boolean indexing;
    private boolean closing;
    private boolean ocrRunning;
    private int searchRevision;
    // Access the index only on the single worker thread.
    private LibraryIndex index;

    public static void main(String[] args) {
        System.setProperty("apple.laf.useScreenMenuBar", "true");
        System.setProperty("apple.awt.application.name", TITLE);
        SwingUtilities.invokeLater(() -> {
            try { UIManager.setLookAndFeel(UIManager.getSystemLookAndFeelClassName()); }
            catch (Exception failure) { System.err.println(failure.getMessage()); }
            SearchApp app = new SearchApp();
            app.window.setVisible(true);
            if (args.length == 1 && args[0].equals("--smoke")) {
                var timer = new Timer(450, event -> app.close());
                timer.setRepeats(false);
                timer.start();
            } else if (args.length > 0) {
                app.folders.clear();
                for (String folder : args) app.folders.add(Path.of(folder).toAbsolutePath().normalize());
                app.reindex();
            } else if (!app.folders.isEmpty()) {
                app.reindex();
            }
        });
    }

    private SearchApp() {
        for (String folder : preferences.get("folders", "").split("\n")) {
            if (!folder.isBlank()) folders.add(Path.of(folder));
        }
        window.setMinimumSize(new Dimension(710, 440));
        window.setSize(1000, 620);
        window.setLocationByPlatform(true);
        window.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);
        window.addWindowListener(new WindowAdapter() {
            @Override public void windowClosing(WindowEvent event) { close(); }
        });

        phrase.putClientProperty("JTextField.variant", "search");
        phrase.getAccessibleContext().setAccessibleName("Search phrase");
        phrase.setFont(new Font(Font.DIALOG, Font.PLAIN, 18));
        phrase.getDocument().addDocumentListener(new DocumentListener() {
            @Override public void insertUpdate(DocumentEvent event) { restartSearch(); }
            @Override public void removeUpdate(DocumentEvent event) { restartSearch(); }
            @Override public void changedUpdate(DocumentEvent event) { restartSearch(); }
        });
        debounce.setRepeats(false);
        var modes = new ButtonGroup();
        modes.add(exact);
        modes.add(flexible);
        exact.setToolTipText("Find the literal text, including case and punctuation.");
        flexible.setToolTipText("Find adjacent syllables or words with script-specific normalization.");
        exact.addActionListener(event -> restartSearch());
        flexible.addActionListener(event -> restartSearch());
        language.addActionListener(event -> restartSearch());
        format.addActionListener(event -> restartSearch());

        var tools = new JPanel(new BorderLayout(8, 8));
        tools.setBorder(BorderFactory.createEmptyBorder(10, 12, 8, 12));
        var modeRow = row();
        modeRow.add(exact);
        modeRow.add(flexible);
        var searchRow = new JPanel(new BorderLayout(8, 0));
        searchRow.add(phrase, BorderLayout.CENTER);
        searchRow.add(modeRow, BorderLayout.EAST);
        tools.add(searchRow, BorderLayout.NORTH);
        var filters = row();
        manage.addActionListener(event -> manageFolders());
        filters.add(manage);
        rebuild.addActionListener(event -> reindex());
        filters.add(rebuild);
        language.getAccessibleContext().setAccessibleName("Language");
        format.getAccessibleContext().setAccessibleName("File format");
        filters.add(language);
        filters.add(format);
        tools.add(filters, BorderLayout.CENTER);
        window.add(tools, BorderLayout.NORTH);

        preview.setEditable(false);
        preview.setBorder(BorderFactory.createEmptyBorder(12, 16, 16, 16));
        preview.getAccessibleContext().setAccessibleName("Highlighted text preview");
        heading.setFont(heading.getFont().deriveFont(Font.BOLD, 16f));
        heading.putClientProperty("html.disable", true);
        location.putClientProperty("html.disable", true);
        var title = new JPanel(new java.awt.GridLayout(2, 1, 0, 3));
        title.add(heading);
        title.add(location);
        var previewHeader = new JPanel(new BorderLayout(8, 0));
        previewHeader.setBorder(BorderFactory.createEmptyBorder(9, 12, 8, 12));
        previewHeader.add(title, BorderLayout.CENTER);
        previewHeader.add(open, BorderLayout.EAST);
        open.setEnabled(false);
        open.addActionListener(event -> {
            var hit = results.getSelectedValue();
            if (hit != null) openFile(hit.path());
        });
        var previewPanel = new JPanel(new BorderLayout());
        previewPanel.add(previewHeader, BorderLayout.NORTH);
        previewPanel.add(new JScrollPane(preview), BorderLayout.CENTER);

        results.setSelectionMode(ListSelectionModel.SINGLE_SELECTION);
        results.setCellRenderer(new DefaultListCellRenderer() {
            @Override public java.awt.Component getListCellRendererComponent(JList<?> list, Object value,
                    int position, boolean selected, boolean focused) {
                var label = (JLabel) super.getListCellRendererComponent(list, value, position, selected, focused);
                var hit = (LibraryIndex.Hit) value;
                label.putClientProperty("html.disable", true);
                label.setText(hit.path().getFileName() + "  ·  " + hit.location());
                label.setBorder(BorderFactory.createEmptyBorder(8, 8, 8, 8));
                return label;
            }
        });
        results.addListSelectionListener(event -> { if (!event.getValueIsAdjusting()) showHit(results.getSelectedValue()); });
        var split = new JSplitPane(JSplitPane.HORIZONTAL_SPLIT, new JScrollPane(results), previewPanel);
        split.setResizeWeight(0.30);
        split.setDividerLocation(315);
        tabs.addTab("Search results", split);

        needsOcr.setSelectionMode(ListSelectionModel.SINGLE_SELECTION);
        needsOcr.addListSelectionListener(event -> updateButtons());
        var ocrPanel = new JPanel(new BorderLayout());
        var ocrControls = row();
        var configure = new JButton("Choose OCR Script…");
        configure.addActionListener(event -> chooseScript());
        ocrControls.add(configure);
        runOcr.addActionListener(event -> runSelectedOcr());
        ocrControls.add(runOcr);
        ocrPanel.add(new JScrollPane(needsOcr), BorderLayout.CENTER);
        ocrPanel.add(ocrControls, BorderLayout.NORTH);
        tabs.addTab("Needs OCR (0)", ocrPanel);

        JList<LibraryIndex.Problem> issues = new JList<>(problems);
        issues.setCellRenderer(new DefaultListCellRenderer() {
            @Override public java.awt.Component getListCellRendererComponent(JList<?> list, Object value,
                    int position, boolean selected, boolean focused) {
                var label = (JLabel) super.getListCellRendererComponent(list, value, position, selected, focused);
                var problem = (LibraryIndex.Problem) value;
                label.putClientProperty("html.disable", true);
                label.setText(problem.path() + "  ·  " + problem.reason());
                return label;
            }
        });
        tabs.addTab("Skipped (0)", new JScrollPane(issues));
        window.add(tabs, BorderLayout.CENTER);
        var footer = new JPanel(new java.awt.GridLayout(2, 1));
        footer.setBorder(BorderFactory.createEmptyBorder(5, 12, 7, 12));
        status.putClientProperty("html.disable", true);
        progress.putClientProperty("html.disable", true);
        footer.add(status);
        footer.add(progress);
        window.add(footer, BorderLayout.SOUTH);
        updateButtons();
    }

    private static JPanel row() { return new JPanel(new FlowLayout(FlowLayout.LEADING, 5, 0)); }

    private static Font tibetanFont(int size) {
        var font = new Font("Kailasa", Font.PLAIN, size);
        return font.canDisplay('བ') ? font : new Font(Font.DIALOG, Font.PLAIN, size);
    }

    private void manageFolders() {
        var model = new DefaultListModel<Path>();
        model.addAll(folders);
        var list = new JList<>(model);
        var add = new JButton("Add Folder…");
        var remove = new JButton("Remove");
        var buttons = row();
        buttons.add(add);
        buttons.add(remove);
        var panel = new JPanel(new BorderLayout(0, 8));
        var scroll = new JScrollPane(list);
        scroll.setPreferredSize(new Dimension(520, 160));
        panel.add(scroll, BorderLayout.CENTER);
        panel.add(buttons, BorderLayout.SOUTH);
        add.addActionListener(event -> {
            Path folder = pick(true);
            if (folder != null && !model.contains(folder)) model.addElement(folder);
        });
        remove.addActionListener(event -> {
            for (Path folder : list.getSelectedValuesList()) model.removeElement(folder);
        });
        if (JOptionPane.showConfirmDialog(window, panel, "Search Folders", JOptionPane.OK_CANCEL_OPTION,
                JOptionPane.PLAIN_MESSAGE) != JOptionPane.OK_OPTION) return;
        var chosen = java.util.Collections.list(model.elements());
        if (chosen.equals(folders)) return;
        folders.clear();
        folders.addAll(chosen);
        preferences.put("folders", String.join("\n", folders.stream().map(Path::toString).toList()));
        reindex();
    }

    private Path pick(boolean directory) {
        String flag = "apple.awt.fileDialogForDirectories";
        System.setProperty(flag, Boolean.toString(directory));
        var dialog = new FileDialog(window, directory ? "Choose a Search Folder" : "Choose the Yigdzin OCR Script", FileDialog.LOAD);
        if (!directory) dialog.setFile("ocr.sh");
        try {
            dialog.setVisible(true);
            if (dialog.getFile() == null) return null;
            return Path.of(dialog.getDirectory(), dialog.getFile()).toAbsolutePath().normalize();
        } finally {
            dialog.dispose();
            System.clearProperty(flag);
        }
    }

    private void restartSearch() {
        searchRevision++;
        SwingUtilities.invokeLater(() -> {
            boolean tibetan = phrase.getText().codePoints()
                .anyMatch(code -> Character.UnicodeScript.of(code) == Character.UnicodeScript.TIBETAN);
            var font = tibetan ? tibetanFont(18) : new Font(Font.DIALOG, Font.PLAIN, 18);
            if (!font.equals(phrase.getFont())) phrase.setFont(font);
        });
        if (!indexing) debounce.restart();
    }

    private void reindex() {
        if (indexing || closing) return;
        var selectedFolders = List.copyOf(folders);
        int revision = ++searchRevision;
        debounce.stop();
        indexing = true;
        hits.clear();
        showHit(null);
        scans.clear();
        problems.clear();
        tabs.setTitleAt(1, "Needs OCR");
        tabs.setTitleAt(2, "Skipped");
        updateButtons();
        status.setText("Indexing selected folders…");
        worker.execute(() -> {
            try {
                var next = LibraryIndex.build(selectedFolders, message -> SwingUtilities.invokeLater(() -> status.setText(message)));
                var old = index;
                index = next;
                if (old != null) {
                    try { old.close(); } catch (IOException cleanup) { System.err.println(cleanup.getMessage()); }
                }
                SwingUtilities.invokeLater(() -> {
                    if (closing) return;
                    indexing = false;
                    scans.addAll(next.needsOcr());
                    problems.addAll(next.problems());
                    tabs.setTitleAt(1, "Needs OCR (" + scans.size() + ")");
                    tabs.setTitleAt(2, "Skipped (" + problems.size() + ")");
                    if (!scans.isEmpty()) needsOcr.setSelectedIndex(0);
                    status.setText(selectedFolders.isEmpty() ? "Add a folder to start." : next.indexedFiles() + " files indexed");
                    updateButtons();
                    search();
                });
            } catch (Exception failure) {
                SwingUtilities.invokeLater(() -> {
                    indexing = false;
                    updateButtons();
                    status.setText("Indexing failed · " + failure.getMessage());
                    if (revision == searchRevision) showHit(null);
                });
            }
        });
    }

    private void search() {
        if (closing) return;
        String query = phrase.getText();
        int revision = ++searchRevision;
        if (query.isBlank()) {
            hits.clear();
            tabs.setTitleAt(0, "Search results");
            showHit(null);
            return;
        }
        boolean literal = exact.isSelected();
        String scope = SCOPES[language.getSelectedIndex()];
        String type = format.getSelectedIndex() == 0 ? "" : ((String) format.getSelectedItem()).toLowerCase(Locale.ROOT);
        worker.execute(() -> {
            try {
                List<LibraryIndex.Hit> found = index == null ? List.of() : index.search(query, literal, scope, type);
                SwingUtilities.invokeLater(() -> {
                    if (revision != searchRevision) return;
                    hits.clear();
                    hits.addAll(found);
                    tabs.setTitleAt(0, "Matches (" + (hits.size() == 200 ? "200+" : hits.size()) + ")");
                    if (hits.isEmpty()) {
                        showHit(null);
                        heading.setText("No matches");
                    } else {
                        results.setSelectedIndex(0);
                    }
                });
            } catch (Exception failure) {
                SwingUtilities.invokeLater(() -> {
                    if (revision == searchRevision) status.setText("Search failed · " + failure.getMessage());
                });
            }
        });
    }

    private void showHit(LibraryIndex.Hit hit) {
        open.setEnabled(hit != null);
        preview.setText("");
        if (hit == null) {
            heading.setText("Search your folders");
            location.setText(" ");
            return;
        }
        heading.setText(hit.path().getFileName().toString());
        location.setText(hit.location() + "  ·  " + hit.path().getParent());
        var attributes = new SimpleAttributeSet();
        boolean containsTibetan = (hit.before() + hit.match() + hit.after()).codePoints()
            .anyMatch(code -> Character.UnicodeScript.of(code) == Character.UnicodeScript.TIBETAN);
        StyleConstants.setFontFamily(attributes, containsTibetan ? tibetanFont(21).getFamily() : Font.DIALOG);
        StyleConstants.setFontSize(attributes, containsTibetan ? 21 : 16);
        var highlight = new SimpleAttributeSet(attributes);
        StyleConstants.setBackground(highlight, new Color(255, 226, 151));
        StyleConstants.setForeground(highlight, new Color(45, 34, 12));
        var document = preview.getStyledDocument();
        try {
            document.insertString(0, hit.before(), attributes);
            document.insertString(document.getLength(), hit.match(), highlight);
            document.insertString(document.getLength(), hit.after(), attributes);
            preview.setCaretPosition(hit.before().length());
        } catch (javax.swing.text.BadLocationException failure) {
            throw new IllegalStateException(failure);
        }
    }

    private void chooseScript() {
        Path path = pick(false);
        if (path != null && Files.isRegularFile(path)) preferences.put("ocrScript", path.toString());
    }

    private void runSelectedOcr() {
        Path pdf = needsOcr.getSelectedValue();
        if (pdf == null || ocrRunning || indexing) return;
        Path script = Path.of(preferences.get("ocrScript", ""));
        if (!Files.isRegularFile(script) || !Files.isReadable(script)) {
            chooseScript();
            script = Path.of(preferences.get("ocrScript", ""));
            if (!Files.isRegularFile(script) || !Files.isReadable(script)) return;
        }
        String confirmation = "Send " + pdf.getFileName() + " to Modal for Tibetan OCR with Yigdzin?\n"
            + "This uses your Modal account and may incur GPU charges.\n"
            + "The completed text will be saved beside the PDF.";
        if (JOptionPane.showConfirmDialog(window, confirmation, "Run Yigdzin OCR",
                JOptionPane.OK_CANCEL_OPTION, JOptionPane.QUESTION_MESSAGE) != JOptionPane.OK_OPTION) return;
        Path runner = script;
        ocrRunning = true;
        updateButtons();
        progress.setText("Starting OCR · " + pdf.getFileName());
        new SwingWorker<Path, String>() {
            @Override protected Path doInBackground() throws Exception { return Yigdzin.run(runner, pdf, this::publish); }
            @Override protected void process(List<String> messages) { progress.setText(messages.getLast()); }
            @Override protected void done() {
                ocrRunning = false;
                updateButtons();
                try {
                    Path output = get();
                    progress.setText("OCR saved · " + output.getFileName());
                    reindex();
                } catch (InterruptedException failure) {
                    Thread.currentThread().interrupt();
                    progress.setText("OCR interrupted");
                } catch (ExecutionException failure) {
                    progress.setText("OCR failed · " + pdf.getFileName());
                    JOptionPane.showMessageDialog(window, failure.getCause().getMessage(), "Yigdzin OCR", JOptionPane.ERROR_MESSAGE);
                }
            }
        }.execute();
    }

    private void updateButtons() {
        manage.setEnabled(!indexing && !ocrRunning);
        rebuild.setEnabled(!indexing && !ocrRunning && !folders.isEmpty());
        runOcr.setEnabled(!indexing && !ocrRunning && needsOcr.getSelectedValue() != null);
    }

    private void openFile(Path path) {
        try {
            Desktop.getDesktop().open(path.toFile());
        } catch (Exception failure) {
            JOptionPane.showMessageDialog(window, failure.getMessage(), "Open File", JOptionPane.ERROR_MESSAGE);
        }
    }

    private void close() {
        if (closing) return;
        if (ocrRunning) {
            JOptionPane.showMessageDialog(window, "Keep this window open until the OCR job finishes.", TITLE, JOptionPane.INFORMATION_MESSAGE);
            return;
        }
        closing = true;
        debounce.stop();
        window.dispose();
        worker.execute(() -> {
            try { if (index != null) index.close(); }
            catch (IOException cleanup) { System.err.println(cleanup.getMessage()); }
            System.exit(0);
        });
        worker.shutdown();
    }
}

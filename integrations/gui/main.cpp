#include <QAction>
#include <QApplication>
#include <QClipboard>
#include <QCommandLineParser>
#include <QDesktopServices>
#include <QDir>
#include <QElapsedTimer>
#include <QEvent>
#include <QFileInfo>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QIcon>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QMenu>
#include <QMimeDatabase>
#include <QProcess>
#include <QStandardPaths>
#include <QTimer>
#include <QTreeWidget>
#include <QTreeWidgetItem>
#include <QUrl>
#include <QVBoxLayout>
#include <QWidget>

namespace {

QString abbreviateHome(const QString &path)
{
    const QString home = QDir::homePath();
    if (path == home) {
        return QStringLiteral("~");
    }
    if (path.startsWith(home + QLatin1Char('/'))) {
        return QStringLiteral("~") + path.mid(home.size());
    }
    return path;
}

QString simplifySnippet(QString text)
{
    text.replace(QLatin1Char('\n'), QLatin1Char(' '));
    text.replace(QLatin1Char('\t'), QLatin1Char(' '));
    bool lastSpace = false;
    QString out;
    out.reserve(text.size());
    for (const QChar ch : text) {
        const bool space = ch.isSpace();
        if (space) {
            if (!lastSpace) {
                out.append(QLatin1Char(' '));
            }
        } else {
            out.append(ch);
        }
        lastSpace = space;
    }
    return out.trimmed();
}

} // namespace

class SearchWindow : public QWidget
{
    Q_OBJECT

public:
    SearchWindow(const QString &rbalooBin,
                 const QString &configPath,
                 const QString &under,
                 const QString &initialQuery,
                 const QString &screenshotPath,
                 QWidget *parent = nullptr)
        : QWidget(parent)
        , m_bin(rbalooBin)
        , m_config(configPath)
        , m_under(under)
        , m_screenshot(screenshotPath)
    {
        setWindowTitle(QStringLiteral("rbaloo — Search files"));
        setWindowIcon(QIcon::fromTheme(QStringLiteral("system-search")));
        resize(1040, 620);

        auto *root = new QVBoxLayout(this);
        root->setContentsMargins(10, 10, 10, 8);
        root->setSpacing(8);

        auto *topRow = new QHBoxLayout;
        topRow->setSpacing(8);
        m_edit = new QLineEdit(this);
        m_edit->setPlaceholderText(QStringLiteral("Search files by name, path or content…"));
        m_edit->setClearButtonEnabled(true);
        m_edit->addAction(QIcon::fromTheme(QStringLiteral("system-search")), QLineEdit::LeadingPosition);
        m_edit->setMinimumHeight(34);
        m_edit->installEventFilter(this);
        topRow->addWidget(m_edit, 1);
        root->addLayout(topRow);

        if (!m_under.isEmpty()) {
            m_scope = new QLabel(QStringLiteral("Em: %1").arg(abbreviateHome(m_under)), this);
            root->addWidget(m_scope);
        }

        m_list = new QTreeWidget(this);
        m_list->setColumnCount(3);
        m_list->setHeaderLabels({QStringLiteral("Name"), QStringLiteral("Path"), QStringLiteral("Snippet")});
        m_list->setRootIsDecorated(false);
        m_list->setUniformRowHeights(true);
        m_list->setAlternatingRowColors(true);
        m_list->setSelectionMode(QAbstractItemView::SingleSelection);
        m_list->setContextMenuPolicy(Qt::CustomContextMenu);
        m_list->setIconSize(QSize(20, 20));
        m_list->header()->setStretchLastSection(true);
        m_list->header()->setSectionResizeMode(0, QHeaderView::Interactive);
        m_list->header()->setSectionResizeMode(1, QHeaderView::Interactive);
        m_list->setColumnWidth(0, 280);
        m_list->setColumnWidth(1, 340);
        root->addWidget(m_list, 1);

        auto *bottom = new QHBoxLayout;
        m_status = new QLabel(QStringLiteral("Type to search"), this);
        auto *hint = new QLabel(QStringLiteral("Enter opens  •  right-click: more actions  •  Esc clears/closes"), this);
        bottom->addWidget(m_status, 1);
        bottom->addWidget(hint, 0);
        root->addLayout(bottom);

        m_debounce = new QTimer(this);
        m_debounce->setSingleShot(true);
        m_debounce->setInterval(180);

        connect(m_edit, &QLineEdit::textChanged, this, [this]() {
            if (m_edit->text().trimmed().isEmpty()) {
                m_debounce->stop();
                cancelProcess();
                m_list->clear();
                m_status->setText(QStringLiteral("Type to search"));
                if (!m_screenshot.isEmpty()) {
                    maybeScreenshot();
                }
            } else {
                m_debounce->start();
            }
        });
        connect(m_debounce, &QTimer::timeout, this, &SearchWindow::triggerSearch);
        connect(m_edit, &QLineEdit::returnPressed, this, [this]() {
            if (m_list->topLevelItemCount() > 0) {
                openCurrent();
            } else {
                triggerSearch();
            }
        });
        connect(m_list, &QTreeWidget::itemActivated, this, [this]() { openCurrent(); });
        connect(m_list, &QTreeWidget::itemDoubleClicked, this, [this]() { openCurrent(); });
        connect(m_list, &QTreeWidget::customContextMenuRequested, this, &SearchWindow::showContextMenu);

        m_edit->setFocus();
        if (!initialQuery.isEmpty()) {
            m_edit->setText(initialQuery);
            m_edit->selectAll();
        }
    }

protected:
    bool eventFilter(QObject *obj, QEvent *event) override
    {
        if (obj == m_edit && event->type() == QEvent::KeyPress) {
            auto *ke = static_cast<QKeyEvent *>(event);
            if (ke->key() == Qt::Key_Down && m_list->topLevelItemCount() > 0) {
                m_list->setFocus();
                m_list->setCurrentItem(m_list->topLevelItem(0));
                return true;
            }
            if (ke->key() == Qt::Key_Escape) {
                if (!m_edit->text().isEmpty()) {
                    m_edit->clear();
                } else {
                    close();
                }
                return true;
            }
        }
        return QWidget::eventFilter(obj, event);
    }

    void keyPressEvent(QKeyEvent *event) override
    {
        if (event->key() == Qt::Key_Escape) {
            close();
            return;
        }
        QWidget::keyPressEvent(event);
    }

private slots:
    void triggerSearch()
    {
        runSearch(m_edit->text().trimmed());
    }

    void onProcessFinished()
    {
        auto *proc = qobject_cast<QProcess *>(sender());
        if (!proc || proc != m_proc) {
            return;
        }
        const QByteArray out = proc->readAllStandardOutput();
        const QString err = QString::fromUtf8(proc->readAllStandardError()).trimmed();
        m_elapsedTimer.invalidate();
        if (proc->exitStatus() != QProcess::NormalExit || proc->exitCode() != 0) {
            m_list->clear();
            m_status->setText(QStringLiteral("Search error: %1").arg(err.isEmpty() ? QStringLiteral("rbaloo failed") : err));
            maybeScreenshot();
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(out);
        if (!doc.isArray()) {
            m_list->clear();
            m_status->setText(QStringLiteral("Invalid response from rbaloo"));
            maybeScreenshot();
            return;
        }
        const QJsonArray hits = doc.array();
        m_list->clear();
        QMimeDatabase mimeDb;
        for (const QJsonValue &value : hits) {
            const QJsonObject obj = value.toObject();
            const QString path = obj.value(QStringLiteral("path")).toString();
            if (path.isEmpty()) {
                continue;
            }
            const QString name = obj.value(QStringLiteral("name")).toString();
            const QString snippet = simplifySnippet(obj.value(QStringLiteral("snippet")).toString());
            auto *item = new QTreeWidgetItem(m_list);
            item->setText(0, name.isEmpty() ? QFileInfo(path).fileName() : name);
            item->setText(1, abbreviateHome(path));
            item->setText(2, snippet);
            item->setData(0, Qt::UserRole, path);
            item->setToolTip(0, path);
            item->setToolTip(1, path);
            if (!snippet.isEmpty()) {
                item->setToolTip(2, snippet);
            }
            const QMimeType mime = mimeDb.mimeTypeForFile(path, QMimeDatabase::MatchExtension);
            QIcon icon = QIcon::fromTheme(mime.iconName());
            if (icon.isNull()) {
                icon = QIcon::fromTheme(QStringLiteral("text-x-generic"));
            }
            item->setIcon(0, icon);
        }
        if (!hits.isEmpty()) {
            m_list->setCurrentItem(m_list->topLevelItem(0));
        }
        const qint64 ms = m_elapsedTimer.isValid() ? m_elapsedTimer.elapsed() : 0;
        m_status->setText(QStringLiteral("%1 result(s)%2")
                              .arg(hits.size())
                              .arg(m_elapsedTimer.isValid() ? QStringLiteral(" • %1 ms").arg(ms) : QString()));
        maybeScreenshot();
    }

    void openCurrent()
    {
        const QString path = currentPath();
        if (path.isEmpty()) {
            return;
        }
        QDesktopServices::openUrl(QUrl::fromLocalFile(path));
        if (m_screenshot.isEmpty()) {
            close();
        }
    }

    void revealCurrent()
    {
        const QString path = currentPath();
        if (path.isEmpty()) {
            return;
        }
        if (QFileInfo::exists(path)) {
            QProcess::startDetached(QStringLiteral("dolphin"), {QStringLiteral("--select"), path});
        } else {
            const QString dir = QFileInfo(path).absolutePath();
            QProcess::startDetached(QStringLiteral("dolphin"), {dir});
        }
        if (m_screenshot.isEmpty()) {
            close();
        }
    }

    void copyCurrentPath()
    {
        const QString path = currentPath();
        if (!path.isEmpty()) {
            QApplication::clipboard()->setText(path);
            m_status->setText(QStringLiteral("Path copied: %1").arg(abbreviateHome(path)));
        }
    }

    void showContextMenu(const QPoint &pos)
    {
        QTreeWidgetItem *item = m_list->itemAt(pos);
        if (!item) {
            return;
        }
        m_list->setCurrentItem(item);
        QMenu menu(this);
        QAction *openAction = menu.addAction(QIcon::fromTheme(QStringLiteral("document-open")), QStringLiteral("Open"));
        QAction *revealAction = menu.addAction(QIcon::fromTheme(QStringLiteral("folder-open")), QStringLiteral("Open containing folder in Dolphin"));
        menu.addSeparator();
        QAction *copyAction = menu.addAction(QIcon::fromTheme(QStringLiteral("edit-copy")), QStringLiteral("Copy path"));
        QAction *chosen = menu.exec(m_list->viewport()->mapToGlobal(pos));
        if (chosen == openAction) {
            openCurrent();
        } else if (chosen == revealAction) {
            revealCurrent();
        } else if (chosen == copyAction) {
            copyCurrentPath();
        }
    }

private:
    void cancelProcess()
    {
        if (m_proc) {
            m_proc->disconnect(this);
            m_proc->kill();
            m_proc->waitForFinished(200);
            m_proc->deleteLater();
            m_proc = nullptr;
        }
    }

    QString currentPath() const
    {
        const QTreeWidgetItem *item = m_list->currentItem();
        if (!item && m_list->topLevelItemCount() > 0) {
            item = m_list->topLevelItem(0);
        }
        return item ? item->data(0, Qt::UserRole).toString() : QString();
    }

    void runSearch(const QString &query)
    {
        if (query.isEmpty()) {
            return;
        }
        cancelProcess();
        m_currentQuery = query;
        QStringList args;
        if (!m_config.isEmpty()) {
            args << QStringLiteral("--config") << m_config;
        }
        args << QStringLiteral("search") << QStringLiteral("--json") << QStringLiteral("-n") << QStringLiteral("60");
        if (!m_under.isEmpty()) {
            args << QStringLiteral("--under") << m_under;
        }
        args << query;
        m_proc = new QProcess(this);
        connect(m_proc, QOverload<int, QProcess::ExitStatus>::of(&QProcess::finished), this, &SearchWindow::onProcessFinished);
        connect(m_proc, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
            if (error == QProcess::FailedToStart) {
                m_status->setText(QStringLiteral("Could not run %1").arg(m_bin));
                maybeScreenshot();
            }
        });
        m_status->setText(QStringLiteral("Searching…"));
        m_elapsedTimer.start();
        m_proc->start(m_bin, args);
    }

    void maybeScreenshot()
    {
        if (m_screenshot.isEmpty() || m_screenshotScheduled) {
            return;
        }
        m_screenshotScheduled = true;
        QTimer::singleShot(250, this, [this]() {
            grab().save(m_screenshot);
            QApplication::quit();
        });
    }

    QLineEdit *m_edit = nullptr;
    QTreeWidget *m_list = nullptr;
    QLabel *m_status = nullptr;
    QLabel *m_scope = nullptr;
    QProcess *m_proc = nullptr;
    QTimer *m_debounce = nullptr;
    QElapsedTimer m_elapsedTimer;
    QString m_bin;
    QString m_config;
    QString m_under;
    QString m_screenshot;
    QString m_currentQuery;
    bool m_screenshotScheduled = false;
};

int main(int argc, char **argv)
{
    QApplication app(argc, argv);
    QApplication::setApplicationName(QStringLiteral("rbaloo-search"));
    QApplication::setApplicationDisplayName(QStringLiteral("rbaloo Search"));
    QApplication::setApplicationVersion(QStringLiteral("0.1.0"));
    QApplication::setOrganizationName(QStringLiteral("rbaloo"));
    QApplication::setDesktopFileName(QStringLiteral("rbaloo-search"));
    QApplication::setWindowIcon(QIcon::fromTheme(QStringLiteral("system-search")));

    QCommandLineParser parser;
    parser.setApplicationDescription(QStringLiteral("Native Qt search over the rbaloo index"));
    parser.addHelpOption();
    parser.addVersionOption();
    QCommandLineOption underOpt(QStringLiteral("under"), QStringLiteral("Restrict the search to directory <dir>."), QStringLiteral("dir"));
    QCommandLineOption configOpt(QStringLiteral("config"), QStringLiteral("rbaloo configuration file."), QStringLiteral("file"));
    QCommandLineOption binOpt(QStringLiteral("bin"), QStringLiteral("Path to the rbaloo binary."), QStringLiteral("bin"));
    QCommandLineOption screenshotOpt(QStringLiteral("screenshot"), QStringLiteral("Save a PNG of the results and quit (test)."), QStringLiteral("file"));
    parser.addOption(underOpt);
    parser.addOption(configOpt);
    parser.addOption(binOpt);
    parser.addOption(screenshotOpt);
    parser.addPositionalArgument(QStringLiteral("query"), QStringLiteral("Initial search term."), QStringLiteral("[query]"));
    parser.process(app);

    QString bin = parser.value(binOpt);
    if (bin.isEmpty()) {
        bin = QStandardPaths::findExecutable(QStringLiteral("rbaloo"));
    }
    if (bin.isEmpty()) {
        bin = QDir::homePath() + QStringLiteral("/.local/bin/rbaloo");
    }
    if (!QFileInfo::exists(bin)) {
        qCritical("rbaloo-search: rbaloo binary not found (%s)", qPrintable(bin));
        return 2;
    }

    QString under = parser.value(underOpt);
    if (!under.isEmpty()) {
        under = QDir::cleanPath(QFileInfo(under).absoluteFilePath());
    }

    const QString query = parser.positionalArguments().join(QLatin1Char(' '));
    SearchWindow window(bin, parser.value(configOpt), under, query, parser.value(screenshotOpt));
    window.show();
    return app.exec();
}

#include "main.moc"

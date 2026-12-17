// 在每次 WebView 导航时安装，避免偏好设置落到临时 about:blank 文档上。
(() => {
    const style = document.createElement('style');
    style.textContent = `
        #jp-MainLogo { display:none !important; }
        .jp-NotebookPanel { border:0 !important; }
        .jp-Notebook { background:var(--btcq-bg) !important; padding-top:16px !important; }
        :root { --btcq-bg:#10131a; --btcq-panel:#151922; --btcq-surface:#1c212c;
          --btcq-border:#2a3140; --btcq-hover:#252c3a; --btcq-primary:#4b6dda; --btcq-accent:#85a4ff;
          --jp-layout-color0:var(--btcq-bg) !important; --jp-layout-color1:var(--btcq-panel) !important;
          --jp-layout-color2:var(--btcq-surface) !important; --jp-border-color1:var(--btcq-border) !important;
          --jp-brand-color1:var(--btcq-primary) !important; --jp-brand-color2:var(--btcq-accent) !important;
          --jp-ui-font-size1:12px; }
        :root[data-btcq-theme="light"] { --btcq-bg:#dde2ea; --btcq-panel:#eaedf2; --btcq-surface:#d5dce6;
          --btcq-border:#b7c2d2; --btcq-hover:#c9d3e2; --btcq-primary:#4063cc; --btcq-accent:#3658b8;
          --jp-cell-editor-background:var(--btcq-panel) !important; }
        :root[data-btcq-theme="light"] .cm-editor,
        :root[data-btcq-theme="light"] .cm-gutters { background:var(--btcq-panel) !important; }
        .jp-NotebookPanel-toolbar { background:var(--btcq-panel) !important; border-bottom:1px solid var(--btcq-border) !important; }
        .jp-ToolbarButtonComponent { border-radius:5px; transition:background-color 140ms ease-out; }
        .jp-ToolbarButtonComponent:hover { background:var(--btcq-hover) !important; }
        @media (prefers-reduced-motion:reduce) { .jp-ToolbarButtonComponent { transition:none; } }
        .jp-RenderedHTMLCommon h1 { font-size:22px !important; margin:8px 0 !important; }
    `;
    window.__btcquantApplyPreferences = () => {
        const prefs = window.__btcquantPreferences;
        if (!prefs || !document.documentElement) return;
        document.documentElement.dataset.btcqTheme = prefs.theme === 'JupyterLab Light' ? 'light' : 'dark';
        document.documentElement.style.setProperty('--jp-code-font-size', prefs.fontSize + 'px', 'important');
        const app = window.jupyterapp;
        if (app?.commands.hasCommand('apputils:change-theme') &&
                window.__btcquantTheme !== prefs.theme && !window.__btcquantThemePending) {
            const theme = prefs.theme;
            window.__btcquantThemePending = true;
            Promise.resolve(app.restored)
                .then(() => app.commands.execute('apputils:change-theme', { theme }))
                .then(() => { window.__btcquantTheme = theme; })
                .catch(console.error)
                .finally(() => { window.__btcquantThemePending = false; });
        }
        for (const panel of Array.from(window.jupyterapp?.shell?.widgets('main') ?? [])) {
            const context = panel.context;
            if (context && Date.now() - (panel.__btcquantSavedAt || 0) >= prefs.autosave * 1000) {
                panel.__btcquantSavedAt = Date.now();
                if (context.model?.dirty && !panel.__btcquantSaving) {
                    panel.__btcquantSaving = true;
                    context.save().catch(console.error).finally(() => { panel.__btcquantSaving = false; });
                }
            }
        }
    };
    const install = () => {
        document.head.appendChild(style);
        window.__btcquantApplyPreferences();
        setInterval(window.__btcquantApplyPreferences, 1000);
        let attempts = 0;
        const timer = setInterval(() => {
            const app = window.jupyterapp;
            if (!app?.shell) { if (++attempts > 600) clearInterval(timer); return; }
            clearInterval(timer);
            Promise.resolve(app.restored).then(() => {
                const shell = app.shell;
                shell.collapseLeft?.();
                shell.collapseRight?.();
                const hidden = [shell._topHandler?.panel, shell._menuHandler?.panel,
                    shell._headerPanel, shell._bottomPanel, shell._leftHandler?.sideBar,
                    shell._rightHandler?.sideBar, shell._leftHandler?.area, shell._rightHandler?.area].filter(Boolean);
                const hideChrome = () => {
                    let changed = false;
                    hidden.forEach(widget => { if (!widget.isHidden) { widget.hide(); changed = true; } });
                    if (changed) { shell.fit(); shell.update(); }
                };
                hideChrome();
                const observer = new MutationObserver(hideChrome);
                hidden.forEach(widget => observer.observe(widget.node, { attributes:true, attributeFilter:['class'] }));
                shell.fit();
                shell.update();
                window.dispatchEvent(new Event('resize'));
            }).catch(console.error);
        }, 100);
    };
    if (document.head) install();
    else document.addEventListener('DOMContentLoaded', install, { once:true });
})();

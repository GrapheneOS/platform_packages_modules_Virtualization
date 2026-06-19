(function() {
    // Delay (in milliseconds) before refocusing the terminal after a blur.
    // A value of 0ms (next tick) is too fast and can lead to a race condition in WebKit
    // (especially in non-touch mode), where it processes the focus request before the
    // blur state has settled, causing immediate focus loss (null input connection).
    // 50ms is experimentally sufficient to stabilize the focus transition.
    const REFOCUS_DELAY_MS = 50;

    const isOtherInputActive = (ae) => {
        if (!ae) return false;
        return ae.tagName === 'INPUT' || (ae.tagName === 'TEXTAREA' && !ae.classList.contains('xterm-helper-textarea'));
    };

    window.addEventListener('focus', () => {
        const ae = document.activeElement;
        if (document.hasFocus() && window.term) {
            if (!isOtherInputActive(ae)) {
                window.term.blur();
                setTimeout(() => {
                    window.term.focus();
                }, REFOCUS_DELAY_MS);
            }
        }
    });
})();

// Registers the service worker with the build version this script was loaded with.
(() => {
    if (!('serviceWorker' in navigator)) return;
    const version = new URL(document.currentScript.src).searchParams.get('v') || '';
    window.addEventListener('load', () => {
        navigator.serviceWorker.register('/sw.js?v=' + encodeURIComponent(version), { scope: '/' })
            .catch((error) => console.warn('Service worker registration failed', error));
    });
})();

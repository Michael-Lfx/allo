export function renderBrandHtml(html: string, env: Record<string, string | undefined>): string {
  const values: Record<string, string> = {
    __BRAND_NAME__: env.VITE_BRAND_NAME?.trim() || 'Flowy',
    __BRAND_ICON_URL__: env.VITE_BRAND_ICON_URL?.trim() || './pwa/icon-192.png',
    __BRAND_MANIFEST_URL__: env.VITE_BRAND_MANIFEST_URL?.trim() || './manifest.webmanifest',
    __BRAND_APPLE_TOUCH_ICON_URL__: env.VITE_BRAND_APPLE_TOUCH_ICON_URL?.trim() || './pwa/icon-180.png',
    __BRAND_THEME_COLOR__: env.VITE_BRAND_THEME_COLOR?.trim() || '#4E5969',
  };
  return html.replace(/__BRAND_[A-Z_]+__/g, (key) => {
    const value = values[key];
    if (value === undefined) return key;
    return value.replace(/[&<>"']/g, (ch) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
    })[ch]!);
  });
}

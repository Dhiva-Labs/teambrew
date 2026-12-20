// Vite's import.meta.glob, the one part of vite/client this feature uses:
// the articles are bundled as plain text at build time.
interface ImportMeta {
  glob<T = unknown>(pattern: string, options: { query?: string; import?: string; eager: true }): Record<string, T>;
}

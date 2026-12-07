/// <reference types="vite/client" />
/// <reference types="vite-plugin-svgr/client" />

declare module "virtual:svg-icons" {
    const icons: Record<string, { attrs: Record<string, string>; inner: string }>;
    export default icons;
}

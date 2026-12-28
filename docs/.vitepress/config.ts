import { defineConfig } from 'vitepress';

export default defineConfig({
  title: 'Vant',
  description: 'Zero-VPN, Scoped Remote GPU Sharing and Coding-Agent Gateway',
  base: '/Vant/',
  cleanUrls: true,
  ignoreDeadLinks: true,
  themeConfig: {
    nav: [
      { text: 'Getting Started', link: '/getting-started' },
      { text: 'Connect', link: '/connect' },
      { text: 'Architecture', link: '/architecture' },
      { text: 'Coding Agents', link: '/coding-agents' },
      { text: 'Security', link: '/security-enterprise' },
    ],
    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'Getting Started', link: '/getting-started' },
          { text: 'Architecture', link: '/architecture' },
          { text: 'Coding Agents & MCP', link: '/coding-agents' },
          { text: 'Distributed Split-Compute', link: '/split-compute' },
          { text: 'Security & Enterprise', link: '/security-enterprise' },
          { text: 'SDKs & Migration', link: '/sdks-and-migration' },
        ],
      },
    ],
    socialLinks: [
      { icon: 'github', link: 'https://github.com/John-Varghese-EH/Vant' },
    ],
  },
});

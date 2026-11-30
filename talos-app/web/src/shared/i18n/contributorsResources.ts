export const contributorsResources = {
  en: {
    regionLabel: "Contributors",
    tabsLabel: "Contributor views",
    tabs: {
      wall: "Contributors Wall",
      card: "Contributor Card",
    },
    handleLabel: "Contributor handle",
    handlePlaceholder: "handle",
    viewCard: "Open",
    invalidHandle: "Enter a valid GitHub handle (letters, numbers, or hyphens).",
    refresh: "Refresh",
    openExternal: "Open in browser",
    openError: "Could not open the contributors page in your browser.",
    loadError: "Could not load the contributors page inside the embedded browser.",
    frameTitle: {
      wall: "Talos Contributors Wall",
      card: "Talos Contributor Card ({{handle}})",
    },
  },
  zh: {
    regionLabel: "贡献者",
    tabsLabel: "贡献者视图切换",
    tabs: {
      wall: "贡献者墙",
      card: "贡献者卡片",
    },
    handleLabel: "贡献者账号",
    handlePlaceholder: "账号",
    viewCard: "打开",
    invalidHandle: "请输入有效的 GitHub 账号（仅限字母、数字或连字符）。",
    refresh: "刷新",
    openExternal: "在浏览器打开",
    openError: "未能在浏览器中打开贡献者页面。",
    loadError: "内嵌浏览器未能加载贡献者页面，可尝试在浏览器中打开。",
    frameTitle: {
      wall: "Talos 贡献者墙",
      card: "Talos 贡献者卡片 ({{handle}})",
    },
  },
} as const;

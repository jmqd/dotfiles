// Must match agent_feedback::HOST_NAME and the Home Manager host manifest.
const HOST = "com.jmq.agent_feedback";
const MENU_ID = "agent-feedback";

chrome.runtime.onInstalled.addListener(async () => {
  // A reload keeps existing menu items, and creating a duplicate id throws.
  await chrome.contextMenus.removeAll();
  chrome.contextMenus.create({ id: MENU_ID, title: "Leave feedback for agent", contexts: ["all"] });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId !== MENU_ID || tab?.id === undefined) return;
  chrome.tabs.sendMessage(tab.id, { type: "open" }, { frameId: info.frameId }).catch((err) => {
    // No content script: a chrome:// page, the Web Store, or a tab opened
    // before the extension loaded (reload it).
    console.warn("[agent-feedback] cannot open panel:", err.message);
  });
});

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || message?.type !== "save") return false;
  chrome.runtime
    .sendNativeMessage(HOST, { type: "save", note: message.note })
    .then(sendResponse, (err) => sendResponse({ ok: false, error: err.message }));
  return true;
});

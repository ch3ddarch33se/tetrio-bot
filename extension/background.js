// The toolbar button opens the arena at "Human vs bot", or goes to the arena that is already open.
browser.action.onClicked.addListener(async () => {
  const [tab] = await browser.tabs.query({ url: browser.runtime.getURL('*') });
  if (!tab) return browser.tabs.create({ url: 'index.html?mode=human' });
  await browser.tabs.update(tab.id, { active: true });
  return browser.windows.update(tab.windowId, { focused: true });
});

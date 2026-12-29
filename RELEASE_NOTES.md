What's new in jpdf v1.0.4

- Add a Chapters panel that reads embedded PDF outlines with nested bookmarks, active-chapter tracking and destination jumps
- Add tab context menus with Close tab and Duplicate tab
- Open AI chat as a full-height right column, restore the exact layout when toggled and open new chats next to their source tab
- Make tab operations undoable and redoable, restoring closed tabs with their view, tool, colours and completed attachments
- Retry model loading when opening chats and load provider status at startup
- Keep PDF opening fast: chapters parse off the main thread, named destinations resolve in one pass, large outlines are virtualized and page layout lookups are faster
- Fix chapter jumps on rotated pages, hidden-tab restore edge cases and pop-out tab actions

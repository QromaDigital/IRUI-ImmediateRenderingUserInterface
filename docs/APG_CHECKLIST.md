# WAI-ARIA APG Conformance Checklist (List 4 #93)

Use this checklist when auditing interactive IRUI widgets against the
[WAI-ARIA Authoring Practices Guide](https://www.w3.org/WAI/ARIA/apg/).

| Widget | Role | Keyboard expectations | Required state/props |
|---|---|---|---|
| **Button** | `Button` | `Enter` / `Space` activate | non-empty accessible name, `disabled` |
| **Checkbox / Tri-state** | `Checkbox` | `Space` toggles | `checked` (`true`/`false`/mixed), label |
| **Radio group** | `Radio` | `Tab` enters, arrows move & select | `checked`, group label |
| **Tabs** | `Tab` / `TabList` | `Left`/`Right`/`Home`/`End` | `selected`, associated panel |
| **Combo box / Select** | `ComboBox` | `Down`/`Up`/`Home`/`End`/`Enter`/`Escape`, typeahead | `expanded`, selected value |
| **Menu** | `Menu` / `MenuItem` | `Up`/`Down`/`Home`/`End`/`Enter`/`Escape` | `disabled`, `expanded` for submenus |
| **Slider** | `Slider` | `Left`/`Right`/`Home`/`End`/`PageUp`/`PageDown` | `value`, `min`, `max` |
| **Dialog / Modal** | `Dialog` | `Escape` closes, focus stays inside & restores on close | title/name, modal flag |
| **Progress bar** | `Progress` | non-interactive | `value`, `min`, `max` |
| **Toast / Alert** | live region | non-blocking | `live` (`polite` / `assertive`) |

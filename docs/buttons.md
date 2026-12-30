# Cards and their buttons

How a button looks and where it goes, the same as on today's Mac and iPhone (aere-browser, `docs/design/cards-and-buttons.md`, which has the
reasons and the pictures). Every button is one of the kinds in `crates/loft-ui/src/buttons.rs`; `clippy.toml` refuses gpui-kit's own
`Button::new` and looks anywhere else.

| Kind | Looks | For |
|---|---|---|
| `main` | filled with ink | the one thing most people want; one on a card |
| `sure` | the same in red | the yes that takes something away |
| `soft` | a light tint | the "no", and other answers |
| `bare` | words, a tint under the pointer | what the card can also do |
| `glyph` | an icon alone, with a tooltip | what everybody knows by its picture |
| `stop` | a drawn red ring with a square of ink | Stop, wherever something can be stopped |
| `close` | the ✕ | closing a card, at its top right |
| `flat`, `pop_up` | a line of ink round it; an arrow | Settings' rows, and beside a field |

A button is as tall as a card's (32). `on_row` is for a row of Settings, a strip or a toast (28), `low` for a bar or a list's row (24).

## Where they go

- **The outline and the shadow are the card's**, never a button's.
- **At the bottom of a card** (`buttons::row`): the bare ones at the far left, the "no" beside the main one, the main one at the bottom right.
  A thread's question in the coordinator's chat (`buttons::row_from_left`) has them from the left, the main one first, as today's app does.
- **On a picture** (`buttons::dock`): at its bottom, in the middle. `hidden_dock` shows only while the pointer is on the picture or the
  keyboard on a button. It needs a picture on which a press does what its main button does.
- **An agent's permission question and its plan** (`ask::sheet::answer`): a row for each answer, numbered, one under the other; beside each other
  in a low window. All of the words show: a row wraps. The number is only for the eye, no key answers. A question of Aere's own, such as whether
  an agent may use a site, has the row at the bottom of the card.
- **Closing** is the ✕, never a "Done" beside other buttons. **Removing** is a trash icon, or in the ⋯ menu.
- **What worked says so on the button**: `copies` and `copy_glyph` show "Copied" for a moment.

What guards a press (`just_came::guard`, `claims_press`) belongs to a card, whatever its buttons look like. An answer to a request takes no tab
stop: a key must not say yes.

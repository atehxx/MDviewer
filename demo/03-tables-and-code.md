# Tables and Code

## Basic table

| Name | Type | Value |
|:-----|:----:|------:|
| Alpha | text | 123 |
| Bravo | number | 456 |
| Charlie | boolean | `true` |

## Table with longer content

| Feature | Description |
|---|---|
| Wrapping | This longer sentence should wrap inside the table cell if the renderer supports it. |
| Alignment | Columns can be aligned to the left, center, or right. |

## Inline code

Run `npm run build`, then inspect the `dist/` directory.

## JavaScript

```javascript
function greet(name) {
  return `Hello, ${name}!`;
}

console.log(greet("MDViewer"));
```

## JSON

```json
{
  "app": "MDViewer",
  "theme": "dark",
  "features": ["tables", "images", "code"]
}
```

## Plain text

```text
First line
    Indented line
Third line
```

## Diff

```diff
- old setting
+ new setting
```

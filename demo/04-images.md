# Image Rendering Tests

This document checks several image formats and Markdown embedding styles. All image files are stored in the local `assets` directory.

## PNG — raster image

![Colorful PNG test pattern](assets/test-pattern.png)

## JPEG — photographic-style image

![A simple landscape in JPEG format](assets/landscape.jpg "JPEG image with a title")

## WebP

![A badge rendered from a WebP file](assets/badge.webp)

## GIF — animated image

![An animated GIF with four frames](assets/animation.gif)

## SVG — vector image

![A vector illustration in SVG format](assets/vector-sample.svg)

## Reference-style image

![The same test pattern using a reference definition][pattern]

[pattern]: assets/test-pattern.png "Image defined using a Markdown reference"

## Image with alt text and title

![A geometric pattern with four colored circles](assets/test-pattern.png "Descriptive image title")

## Repeated image

![The WebP badge, shown again](assets/badge.webp)

## A path that should remain plain code

`assets/test-pattern.png`

# Product notes

<!-- impeccable:product-schema 1 -->

## Platform

Android phones and tablets.

## Users

People with a large collection of videos or pictures across chats, web
sources, or files already on their phone.

## Product Purpose

I want to find something to watch and open it right there. The gallery should
remember the library I was in, where I scrolled, and where I stopped a video.

## Positioning

One viewer and library for Tato, Telegram, supported websites, and local
files. Each source has its own connection, search, and storage rules.

## Operating Context

The app should reopen on the last library. After watching a video, a person
can return to the same spot in the chat or search. Source setup
belongs under **Fuentes** and should explain what access is being granted.

## Capabilities and Constraints

- Gallery stays offline at the app-permission level. The companion handles network requests.
- Libraries and supported offline copies stay encrypted on the phone.
- A source only gets the account or site access the person gave it. Gelbooru's catalog and media stay in memory for the session.
- Use synthetic media to check app updates, lock behavior, and source flows.

## Brand Commitments

Keep the screen dark, the labels plain, and the controls out of the way of
the media. The app's interface is in Spanish.

## Product Principles

Put search and filters where people already look for them. Keep frequent
actions close to the media and put setup under Sources. Give gestures a
visible or screen-reader-friendly alternative.

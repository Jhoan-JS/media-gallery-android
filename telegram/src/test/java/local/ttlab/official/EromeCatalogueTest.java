package local.ttlab.official;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class EromeCatalogueTest {
    @Test public void recognizesTheSitesActiveCategoryAndOnlyUsesItsPreferenceCookie() {
        String html = "<nav><div class=dropdown><div class=dropdown-toggle><svg><use xlink:href='#two'></use></svg></div>"
                + "<ul id=menu-orientation><li><a href=/version/all><svg><use xlink:href='#one'></use></svg></a></li>"
                + "<li><a href=/version/hentai><svg><use xlink:href='#two'></use></svg></a></li></ul></div></nav><div id=albums></div>";
        assertEquals("hentai", EromeCatalogue.parse(html, "https://www.erome.com/explore", 1).category);
        assertEquals("erome_version=fixture%3D", EromeCatalogue.categoryCookie(java.util.Map.of("set-cookie",
                java.util.List.of("erome_session=ignored; Path=/", "erome_version=fixture%3D; Path=/"))));
        assertEquals("", EromeCatalogue.categoryCookie(java.util.Map.of("Set-Cookie",
                java.util.List.of("erome_session=ignored", "erome_version=bad value"))));
        assertFalse(EromeCatalogue.validCategory("transgender"));
        assertFalse(EromeCatalogue.validCategory("../trans"));
    }

    @Test public void readsPublicCardsAndTheirNextPage() {
        String html = "<div id=albums><div class=album><a class=album-link href=/a/clip01>"
                + "<img class='album-thumbnail active' src=https://s35.erome.com/poster.jpg></a>"
                + "<a class=album-title href=/a/clip01>A &amp; B</a></div></div>"
                + "<ul class=pagination><li><a href='?page=2'>Next</a></li></ul>";
        EromeCatalogue.Page page = EromeCatalogue.parse(html, "https://www.erome.com/explore", 1);
        assertEquals(1, page.albums.size());
        assertEquals("clip01", page.albums.get(0).id);
        assertEquals("A & B", page.albums.get(0).title);
        assertEquals("https://s35.erome.com/poster.jpg", page.albums.get(0).thumbnail);
        assertTrue(page.more);
    }

    @Test public void doesNotAcceptOffsiteCardsOrCdnImitations() {
        String html = "<div id=albums><div class=album><a class=album-title href=https://outside.example/a/fake>Outside</a></div>"
                + "<div class=album><a class=album-title href=/a/okay>Real</a>"
                + "<img class=album-thumbnail src=https://s35.erome.com.outside.example/a.png></div></div>"
                + "<ul class=pagination><a href=https://outside.example/explore?page=2>Next</a></ul>";
        EromeCatalogue.Page page = EromeCatalogue.parse(html, "https://www.erome.com/explore", 1);
        assertEquals(1, page.albums.size());
        assertEquals("", page.albums.get(0).thumbnail);
        assertFalse(page.more);
    }
}

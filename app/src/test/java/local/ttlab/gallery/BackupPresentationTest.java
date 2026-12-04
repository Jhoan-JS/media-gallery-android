package local.ttlab.gallery;

import org.junit.Test;
import static org.junit.Assert.*;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;

public final class BackupPresentationTest {
    private static final char[] PASSWORD="portable backup passphrase".toCharArray();

    @Test public void pinnedChatAndCustomCoverSurviveExportAndRestoreRoundTrip() throws Exception {
        MemoryStore source=new MemoryStore();
        source.addChannel(7,"Pinned Studio");
        source.addChannel(11,"Regular Archive");
        Item pinnedVideo=new Item(42,7,"intro.mp4","video/mp4",262144L,1700000000L,1280,720,15,"rev-42");
        Item otherVideo=new Item(99,11,"clip.mp4","video/mp4",131072L,1700000100L,640,360,8,"rev-99");
        source.addMedia(pinnedVideo);
        source.addMedia(otherVideo);
        source.pinChat(7);
        byte[] customCover=syntheticJpeg(320,180);
        assertTrue(source.saveCover(pinnedVideo,customCover));

        List<String> progressStages=new ArrayList<>();
        byte[] archive=exportArchive(source,(message,count)->progressStages.add(message+":"+count));

        assertFalse(new String(archive,StandardCharsets.ISO_8859_1).contains("Pinned Studio"));
        assertArrayEquals(customCover,source.cover(pinnedVideo));

        MemoryStore restored=new MemoryStore();
        assertTrue(restored.pinnedChats().isEmpty());
        assertNull(restored.cover(pinnedVideo));

        restoreArchive(archive,restored,BackupPresentationTest::validateSyntheticJpeg);

        assertEquals(Set.of(7),restored.pinnedChats());
        assertTrue(restored.isPinned(7));
        assertFalse(restored.isPinned(11));
        assertArrayEquals(customCover,restored.cover(pinnedVideo));
        assertNull(restored.cover(otherVideo));
        assertTrue(progressStages.contains("covers:1"));
        assertTrue(progressStages.contains("pins:1"));
    }

    @Test public void rejectsMissingPresentationEntriesAndInvalidCoverOrRevision() throws Exception {
        MemoryStore source=new MemoryStore();
        source.addChannel(7,"Pinned Studio");
        Item video=new Item(42,7,"intro.mp4","video/mp4",262144L,1700000000L,1280,720,15,"rev-42");
        source.addMedia(video);
        source.pinChat(7);
        assertTrue(source.saveCover(video,syntheticJpeg(240,160)));

        byte[] archive=exportArchive(source,(message,count)->{});
        List<String> names=new ArrayList<>();
        List<byte[]> payloads=new ArrayList<>();
        BackupArchive.read(new ByteArrayInputStream(archive),PASSWORD,(name,bytes)->{names.add(name);payloads.add(bytes);});

        // Omitting the pinned chat record after manifest declared 1 pin must fail finish().
        ByteArrayOutputStream missingPin=new ByteArrayOutputStream();
        BackupArchive.write(missingPin,PASSWORD,writer->{
            for(int i=0;i<names.size();i++)if(!"chat-pin/7".equals(names.get(i)))writer.put(names.get(i),payloads.get(i));
        });
        reject(()->restoreArchive(missingPin.toByteArray(),new MemoryStore(),BackupPresentationTest::validateSyntheticJpeg));

        // Omitting the cover record after manifest declared 1 cover must fail finish().
        ByteArrayOutputStream missingCover=new ByteArrayOutputStream();
        BackupArchive.write(missingCover,PASSWORD,writer->{
            for(int i=0;i<names.size();i++)if(!"cover/7/42".equals(names.get(i)))writer.put(names.get(i),payloads.get(i));
        });
        reject(()->restoreArchive(missingCover.toByteArray(),new MemoryStore(),BackupPresentationTest::validateSyntheticJpeg));

        // Corrupt cover JPEG must be rejected during restore.
        reject(()->restoreArchive(archive,new MemoryStore(),jpeg->{throw new IOException("bad jpeg");}));

        // Cover whose revision no longer matches the restored video item must be rejected.
        int coverIndex=names.indexOf("cover/7/42");
        byte[] tamperedRevision=GalleryBackup.encode(out->{
            out.writeInt(7);out.writeInt(42);GalleryBackup.string(out,"rev-other");
            byte[] jpeg=syntheticJpeg(240,160);
            out.writeInt(jpeg.length);out.write(jpeg);
        });
        ByteArrayOutputStream wrongRevision=new ByteArrayOutputStream();
        BackupArchive.write(wrongRevision,PASSWORD,writer->{
            for(int i=0;i<names.size();i++)writer.put(names.get(i),i==coverIndex?tamperedRevision:payloads.get(i));
        });
        reject(()->restoreArchive(wrongRevision.toByteArray(),new MemoryStore(),BackupPresentationTest::validateSyntheticJpeg));
    }

    private static byte[] exportArchive(MemoryStore source,GalleryBackup.Progress progress) throws IOException {
        long channels=source.channels.size(),media=source.media.size();
        int[] presentation=PresentationBackup.counts(source,media,channels);
        ByteArrayOutputStream out=new ByteArrayOutputStream();
        BackupArchive.write(out,PASSWORD,writer->{
            writer.put("manifest",GalleryBackup.encode(d->{
                d.writeInt(GalleryBackup.LOGICAL_VERSION);GalleryBackup.string(d,"telegram");
                d.writeLong(channels);d.writeLong(media);d.writeInt(Source.CHUNK);d.writeLong(0L);
                for(int i=0;i<5;i++)d.writeLong(0L);
                d.writeInt(0);
                PresentationBackup.writeManifest(d,presentation);
            }));
            for(Map.Entry<Integer,String> ch:source.channels.entrySet()){
                int id=ch.getKey();String title=ch.getValue();
                writer.put("channel/"+id,GalleryBackup.encode(d->{d.writeInt(id);GalleryBackup.string(d,title);}));
            }
            for(Item item:source.media.values()){
                writer.put("item/"+item.key(),GalleryBackup.encode(d->{
                    d.writeInt(item.id);d.writeInt(item.channel);GalleryBackup.string(d,item.name);
                    GalleryBackup.string(d,item.mime);d.writeLong(item.size);d.writeLong(item.date);
                    d.writeInt(item.width);d.writeInt(item.height);d.writeInt(item.duration);
                    GalleryBackup.string(d,item.revision);GalleryBackup.string(d,item.contentKey);
                }));
            }
            PresentationBackup.export(source,writer,BackupPresentationTest::validateSyntheticJpeg,()->{},"covers","folders","pins",progress);
        });
        return out.toByteArray();
    }

    private static void restoreArchive(byte[] archive,MemoryStore target,PresentationBackup.JpegValidator validator) throws IOException {
        PresentationBackup[] presentation={null};
        BackupArchive.read(new ByteArrayInputStream(archive),PASSWORD,(name,bytes)->{
            if("manifest".equals(name)){
                DataInputStream d=GalleryBackup.data(bytes);
                assertEquals(GalleryBackup.LOGICAL_VERSION,d.readInt());
                assertEquals("telegram",GalleryBackup.string(d,16));
                long channels=d.readLong(),media=d.readLong();
                assertEquals(Source.CHUNK,d.readInt());
                assertEquals(0L,d.readLong());
                for(int i=0;i<5;i++)assertEquals(0L,d.readLong());
                assertEquals(0,d.readInt());
                presentation[0]=PresentationBackup.readManifest(target,d,media,channels,validator);
                GalleryBackup.end(d);
                return;
            }
            assertNotNull("manifest must precede entries",presentation[0]);
            if(presentation[0].accept(name,bytes))return;
            String[] parts=name.split("/");
            if("channel".equals(parts[0])&&parts.length==2){
                DataInputStream d=GalleryBackup.data(bytes);
                int id=d.readInt();String title=GalleryBackup.string(d,16384);GalleryBackup.end(d);
                target.addChannel(id,title);
                return;
            }
            if("item".equals(parts[0])&&parts.length==3){
                DataInputStream d=GalleryBackup.data(bytes);
                Item item=new Item(d.readInt(),d.readInt(),GalleryBackup.string(d,65536),GalleryBackup.string(d,256),
                    d.readLong(),d.readLong(),d.readInt(),d.readInt(),d.readInt(),GalleryBackup.string(d,16384),GalleryBackup.string(d,1024));
                GalleryBackup.end(d);
                target.addMedia(item);
                return;
            }
            fail("Unexpected archive entry: "+name);
        });
        assertNotNull(presentation[0]);
        presentation[0].finish();
    }

    private static byte[] syntheticJpeg(int width,int height) {
        return new byte[]{
            (byte)0xFF,(byte)0xD8,
            (byte)0xFF,(byte)0xC0,0x00,0x0B,0x08,(byte)(height>>8),(byte)height,(byte)(width>>8),(byte)width,0x01,0x11,0x00,
            (byte)0xFF,(byte)0xD9
        };
    }

    private static void validateSyntheticJpeg(byte[] jpeg) throws IOException {
        PresentationBackup.checkJpegEnvelope(jpeg);
        if(jpeg.length<16||(jpeg[2]&255)!=0xFF||(jpeg[3]&255)!=0xC0)throw new IOException("Missing synthetic SOF0");
        int height=((jpeg[7]&255)<<8)|(jpeg[8]&255);
        int width=((jpeg[9]&255)<<8)|(jpeg[10]&255);
        if(width<1||width>MediaCache.PREVIEW_EDGE||height<1||height>MediaCache.PREVIEW_EDGE)throw new IOException("Invalid JPEG dimensions");
    }

    private interface IoAction {void run() throws IOException;}
    private static void reject(IoAction action) throws IOException {
        try{action.run();fail("invalid presentation archive accepted");}catch(IOException expected){}
    }

    private static final class MemoryStore implements PresentationBackup.Store {
        final Map<Integer,String> channels=new TreeMap<>();
        final Map<String,Item> media=new LinkedHashMap<>();
        final Map<String,CoverEntry> covers=new TreeMap<>();
        final Map<Long,FolderEntry> folders=new TreeMap<>();
        final Set<Integer> pins=new TreeSet<>();

        void addChannel(int id,String title){channels.put(id,title);}
        void addMedia(Item item){media.put(item.key(),item);}
        void pinChat(int channel){if(channels.containsKey(channel))pins.add(channel);}
        boolean isPinned(int channel){return pins.contains(channel);}
        Set<Integer> pinnedChats(){return new LinkedHashSet<>(pins);}
        byte[] cover(Item item){
            CoverEntry entry=covers.get(item.key());
            return entry!=null&&entry.revision.equals(item.revision)?entry.jpeg.clone():null;
        }

        @Override public int[] counts(){
            int members=0;for(FolderEntry folder:folders.values())members+=folder.channels.size();
            return new int[]{covers.size(),folders.size(),members,pins.size()};
        }
        @Override public boolean hasBrokenReferences(){
            for(int channel:pins)if(!channels.containsKey(channel)||channel<=0)return true;
            for(FolderEntry folder:folders.values())for(int channel:folder.channels)if(!channels.containsKey(channel)||channel<=0)return true;
            return false;
        }
        @Override public void forEachCover(PresentationBackup.CoverVisitor visitor) throws IOException {
            for(CoverEntry entry:covers.values()){
                Item item=media.get(entry.channel+"/"+entry.id);
                visitor.accept(entry.channel,entry.id,entry.revision,entry.jpeg.clone(),
                    item==null?null:item.revision,item==null?null:item.mime);
            }
        }
        @Override public void forEachFolder(PresentationBackup.FolderVisitor visitor) throws IOException {
            for(FolderEntry entry:folders.values()){
                int[] members=new int[entry.channels.size()];int i=0;for(int c:entry.channels)members[i++]=c;
                visitor.accept(entry.id,entry.name,entry.nameKey,members);
            }
        }
        @Override public void forEachPinnedChat(PresentationBackup.PinVisitor visitor) throws IOException {
            for(int channel:pins)visitor.accept(channel);
        }
        @Override public boolean hasChannel(int channel){return channels.containsKey(channel);}
        @Override public Item media(int channel,int id){return media.get(channel+"/"+id);}
        @Override public boolean saveCover(Item video,byte[] jpeg){
            if(!video.video()||jpeg==null||jpeg.length==0||jpeg.length>Source.CHUNK)return false;
            Item current=media.get(video.key());
            if(current==null||!current.video()||!current.revision.equals(video.revision))return false;
            if(!covers.containsKey(video.key())&&covers.size()>=Library.MAX_VIDEO_COVERS)return false;
            covers.put(video.key(),new CoverEntry(video.channel,video.id,video.revision,jpeg.clone()));
            return true;
        }
        @Override public void insertFolder(long id,String name,String nameKey){folders.put(id,new FolderEntry(id,name,nameKey));}
        @Override public void insertFolderMember(long folderId,int channel){folders.get(folderId).channels.add(channel);}
        @Override public void insertPinnedChat(int channel){pins.add(channel);}

        private static final class CoverEntry {
            final int channel,id;final String revision;final byte[] jpeg;
            CoverEntry(int channel,int id,String revision,byte[] jpeg){this.channel=channel;this.id=id;this.revision=revision;this.jpeg=jpeg;}
        }
        private static final class FolderEntry {
            final long id;final String name,nameKey;final Set<Integer> channels=new TreeSet<>();
            FolderEntry(long id,String name,String nameKey){this.id=id;this.name=name;this.nameKey=nameKey;}
        }
    }
}

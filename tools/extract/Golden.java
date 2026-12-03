// Golden data for mc-protocol's component decoder and hasher: every item's
// default components, encoded by the server's own stream codecs, plus their
// CRC32C HashOps hash (1.21.5+, what a vanilla client puts into
// container_click).
//
// Format (all VarInts unless noted):
//   item count, then per item: item id, component count, then per component:
//   type id, byte length, bytes, hash flag (u8: 1 = i32 big-endian hash follows)
// Components the static registries cannot encode (datapack holders) are left out.
package rustmc;

import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

class Golden {
    static void varint(ByteArrayOutputStream o, int v) {
        while ((v & ~0x7F) != 0) { o.write((v & 0x7F) | 0x80); v >>>= 7; }
        o.write(v);
    }

    static Method find(Class<?> c, String name, int params) {
        for (Method m : c.getMethods()) if (m.getName().equals(name) && m.getParameterCount() == params) return m;
        throw new IllegalStateException("no " + c + "." + name);
    }

    static Method ENCODE, ENCODE_START;

    static void write(Path out, List<Object> items, Object compReg) throws Exception {
        ENCODE = Class.forName("net.minecraft.network.codec.StreamEncoder").getMethod("encode", Object.class, Object.class);
        ENCODE_START = Class.forName("com.mojang.serialization.Encoder").getMethod("encodeStart", Class.forName("com.mojang.serialization.DynamicOps"), Object.class);
        Class<?> regAccess = Class.forName("net.minecraft.core.RegistryAccess");
        Object root = ItemExtract.staticGet("net.minecraft.core.registries.BuiltInRegistries", "REGISTRY");
        Object access = find(regAccess, "fromRegistryOfRegistries", 1).invoke(null, root);
        Class<?> rfbb = Class.forName("net.minecraft.network.RegistryFriendlyByteBuf");
        Constructor<?> mk = rfbb.getConstructor(Class.forName("io.netty.buffer.ByteBuf"), regAccess);
        Class<?> unpooled = Class.forName("io.netty.buffer.Unpooled");

        Object hashOps = null;
        try {
            Object crc = ItemExtract.staticGet("net.minecraft.util.HashOps", "CRC32C_INSTANCE");
            Object lookup = ItemExtract.vanillaLookup();
            Class<?> provider = Class.forName("net.minecraft.core.HolderLookup$Provider");
            hashOps = find(provider, "createSerializationContext", 1).invoke(lookup, crc);
        } catch (ClassNotFoundException e) { /* before 1.21.5 */ }

        Object itemReg = ItemExtract.staticGet("net.minecraft.core.registries.BuiltInRegistries", "ITEM");
        Method getId = find(itemReg.getClass(), "getId", 1);
        Method compId = find(compReg.getClass(), "getId", 1);
        ByteArrayOutputStream o = new ByteArrayOutputStream();
        varint(o, items.size());
        int ok = 0, failed = 0, hashed = 0;
        for (Object it : items) {
            varint(o, (Integer) getId.invoke(itemReg, it));
            Object comps = ItemExtract.call(it, "components");
            List<byte[]> entries = new ArrayList<>();
            for (Object typed : (Iterable<?>) comps) {
                Object type = ItemExtract.call(typed, "type");
                Object value = ItemExtract.call(typed, "value");
                Object sc = ItemExtract.call(type, "streamCodec");
                if (sc == null) continue;
                Object buf = mk.newInstance(find(unpooled, "buffer", 0).invoke(null), access);
                try {
                    ENCODE.invoke(sc, buf, value);
                } catch (Throwable t) {
                    if (failed++ < 3) { System.out.println("encode " + type + ": " + t + " / " + t.getCause()); }
                    continue;
                }
                byte[] bytes = new byte[(Integer) find(buf.getClass(), "readableBytes", 0).invoke(buf)];
                find(buf.getClass(), "readBytes", 1).getDeclaringClass();
                buf.getClass().getMethod("readBytes", byte[].class).invoke(buf, (Object) bytes);
                ByteArrayOutputStream e = new ByteArrayOutputStream();
                varint(e, (Integer) compId.invoke(compReg, type));
                varint(e, bytes.length);
                e.write(bytes);
                Integer hash = null;
                Object codec = ItemExtract.call(type, "codec");
                if (hashOps != null && codec != null) {
                    try {
                        Object res = ENCODE_START.invoke(codec, hashOps, value);
                        Object h = ((Optional<?>) ItemExtract.call(res, "result")).orElse(null);
                        if (h != null) hash = (Integer) ItemExtract.call(h, "asInt");
                    } catch (Throwable t) { }
                }
                if (hash == null) e.write(0);
                else { e.write(1); int v = hash; e.write(v >>> 24); e.write(v >>> 16); e.write(v >>> 8); e.write(v); hashed++; }
                entries.add(e.toByteArray());
                ok++;
            }
            varint(o, entries.size());
            for (byte[] e : entries) o.write(e);
        }
        Files.write(out, o.toByteArray());
        System.out.println("golden: " + ok + " components (" + hashed + " hashed), " + failed + " not encodable, " + o.size() + " bytes");
    }
}

// Dumps per-version item data by loading Mojang's own server classes:
//   * the network layout of every data component type, every particle
//     type's options and a few other stream codecs, found by walking the
//     StreamCodec object graph by reflection (ByteBufCodecs constants are
//     recognised by identity, factory-made codecs by the method that
//     created their anonymous class, the values they captured by their
//     fields). Codecs with hand-written encode/decode code are reported as
//     {"t":"custom"} and implemented by hand in mc-protocol.
//   * items: name, default max stack size and max damage
//   * golden data: every item's default components encoded with the
//     server's own stream codec, and (1.21.5+) their CRC32C HashOps hashes,
//     so mc-protocol can check its decoder and hasher against vanilla.
//
//   java -cp <libraries>:<server jar, remapped for 1.21.x>:<classes> rustmc.ItemExtract out.json golden.bin
//
// 1.21.x jars must be remapped to Mojang names first (tools/extract/Remap.java):
// this extractor reads class, field and method names directly.
package rustmc;

import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.*;

public class ItemExtract {
    static final Map<Object, String> STATICS = new IdentityHashMap<>();
    static final Map<Object, String> DEFS_BY_OBJ = new IdentityHashMap<>();
    static final Map<String, String> DEFS = new LinkedHashMap<>();
    static final Set<Object> IN_PROGRESS = Collections.newSetFromMap(new IdentityHashMap<>());
    static Class<?> STREAM_CODEC;
    static final List<String> PROBLEMS = new ArrayList<>();

    static String q(String s) {
        StringBuilder b = new StringBuilder("\"");
        for (char c : s.toCharArray()) {
            if (c == '"' || c == '\\') b.append('\\').append(c);
            else if (c < 0x20) b.append(String.format("\\u%04x", (int) c));
            else b.append(c);
        }
        return b.append('"').toString();
    }

    static Object field(Object o, String name) throws Exception {
        for (Class<?> c = o.getClass(); c != null; c = c.getSuperclass()) {
            try {
                Field f = c.getDeclaredField(name);
                f.setAccessible(true);
                return f.get(o);
            } catch (NoSuchFieldException e) { }
        }
        throw new NoSuchFieldException(o.getClass() + "." + name);
    }

    /** Captured values of an anonymous class / lambda, in declaration order. */
    static List<Object> captured(Object o) throws Exception {
        List<Object> out = new ArrayList<>();
        for (Field f : o.getClass().getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers())) continue;
            f.setAccessible(true);
            out.add(f.get(o));
        }
        return out;
    }

    static Object cap(Object o, String suffix) throws Exception {
        for (Field f : o.getClass().getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers())) continue;
            if (f.getName().equals("val$" + suffix) || f.getName().equals(suffix)) {
                f.setAccessible(true);
                return f.get(o);
            }
        }
        throw new NoSuchFieldException(o.getClass().getName() + " captures no " + suffix + " " + Arrays.toString(o.getClass().getDeclaredFields()));
    }

    static String regName(Object resourceKey) throws Exception {
        try { return call(resourceKey, "location").toString(); }
        catch (NoSuchMethodException e) { return call(resourceKey, "identifier").toString(); }
    }

    static Object call(Object o, String m) throws Exception {
        Method mm = null;
        for (Class<?> c = o.getClass(); c != null && mm == null; c = c.getSuperclass())
            for (Method x : c.getDeclaredMethods()) if (x.getName().equals(m) && x.getParameterCount() == 0) { mm = x; break; }
        if (mm == null) for (Method x : o.getClass().getMethods()) if (x.getName().equals(m) && x.getParameterCount() == 0) { mm = x; break; }
        if (mm == null) throw new NoSuchMethodException(o.getClass() + "." + m);
        mm.setAccessible(true);
        return mm.invoke(o);
    }

    static Object staticGet(String cls, String name) throws Exception {
        Field f = Class.forName(cls).getDeclaredField(name);
        f.setAccessible(true);
        return f.get(null);
    }

    // ---------------------------------------------------------------- index of static codecs

    static void indexStatics(List<String> classNames) {
        for (String n : classNames) {
            Class<?> c;
            try {
                c = Class.forName(n, false, ItemExtract.class.getClassLoader());
            } catch (Throwable t) { continue; }
            Field[] fs;
            try { fs = c.getDeclaredFields(); } catch (Throwable t) { continue; }
            for (Field f : fs) {
                if (!Modifier.isStatic(f.getModifiers())) continue;
                if (!STREAM_CODEC.isAssignableFrom(f.getType())) continue;
                try {
                    f.setAccessible(true);
                    Object v = f.get(null);
                    if (v != null && !STATICS.containsKey(v)) STATICS.put(v, simple(c) + "." + f.getName());
                } catch (Throwable t) { }
            }
        }
    }

    static String simple(Class<?> c) {
        String n = c.getName();
        return n.startsWith("net.minecraft.") ? n.substring(14) : n;
    }

    // ---------------------------------------------------------------- the walker

    /** JSON schema of a stream codec. Named static codecs become {"ref":name} with a definition. */
    static String walk(Object codec) throws Exception {
        if (codec == null) return "null";
        String named = STATICS.get(codec);
        String prim = primitive(named);
        if (prim != null) return prim;
        if (named != null) {
            if (!DEFS.containsKey(named) && !IN_PROGRESS.contains(codec)) {
                IN_PROGRESS.add(codec);
                DEFS.put(named, null);
                String body;
                try { body = shape(codec); }
                catch (Throwable t) { DEFS.remove(named); IN_PROGRESS.remove(codec); throw t; }
                DEFS.put(named, body);
                IN_PROGRESS.remove(codec);
            }
            return "{\"ref\":" + q(named) + "}";
        }
        String def = DEFS_BY_OBJ.get(codec);
        if (def != null) return "{\"ref\":" + q(def) + "}";
        if (IN_PROGRESS.contains(codec)) {
            // recursion through an unnamed codec: name it
            String n = "anon" + DEFS_BY_OBJ.size() + ":" + simple(codec.getClass());
            DEFS_BY_OBJ.put(codec, n);
            return "{\"ref\":" + q(n) + "}";
        }
        IN_PROGRESS.add(codec);
        String body = shape(codec);
        IN_PROGRESS.remove(codec);
        String n = DEFS_BY_OBJ.get(codec);
        if (n != null) { DEFS.put(n, body); return "{\"ref\":" + q(n) + "}"; }
        return body;
    }

    static String primitive(String named) {
        if (named == null) return null;
        switch (named) {
            case "network.codec.ByteBufCodecs.BOOL": return "{\"t\":\"bool\"}";
            case "network.codec.ByteBufCodecs.BYTE": return "{\"t\":\"byte\"}";
            case "network.codec.ByteBufCodecs.ROTATION_BYTE": return "{\"t\":\"byte\"}";
            case "network.codec.ByteBufCodecs.SHORT": return "{\"t\":\"short\"}";
            case "network.codec.ByteBufCodecs.UNSIGNED_SHORT": return "{\"t\":\"short\"}";
            case "network.codec.ByteBufCodecs.INT": return "{\"t\":\"int\"}";
            case "network.codec.ByteBufCodecs.VAR_INT": return "{\"t\":\"varint\"}";
            case "network.codec.ByteBufCodecs.OPTIONAL_VAR_INT": return "{\"t\":\"varint\"}";
            case "network.codec.ByteBufCodecs.LONG": return "{\"t\":\"long\"}";
            case "network.codec.ByteBufCodecs.VAR_LONG": return "{\"t\":\"varlong\"}";
            case "network.codec.ByteBufCodecs.FLOAT": return "{\"t\":\"float\"}";
            case "network.codec.ByteBufCodecs.DOUBLE": return "{\"t\":\"double\"}";
            case "network.codec.ByteBufCodecs.BYTE_ARRAY": return "{\"t\":\"bytes\"}";
            case "network.codec.ByteBufCodecs.LONG_ARRAY": return "{\"t\":\"longs\"}";
            case "network.codec.ByteBufCodecs.BIT_SET": return "{\"t\":\"bytes\"}";
            case "network.codec.ByteBufCodecs.STRING_UTF8": return "{\"t\":\"string\"}";
            case "network.codec.ByteBufCodecs.TAG":
            case "network.codec.ByteBufCodecs.TRUSTED_TAG":
            case "network.codec.ByteBufCodecs.COMPOUND_TAG":
            case "network.codec.ByteBufCodecs.TRUSTED_COMPOUND_TAG":
            case "network.codec.ByteBufCodecs.OPTIONAL_COMPOUND_TAG": return "{\"t\":\"nbt\"}";
            case "network.codec.ByteBufCodecs.VECTOR3F": return "{\"t\":\"vec3f\"}";
            case "network.codec.ByteBufCodecs.QUATERNIONF": return "{\"t\":\"quat\"}";
            case "network.codec.ByteBufCodecs.CONTAINER_ID": return "{\"t\":\"varint\"}";
            case "network.codec.ByteBufCodecs.RGB_COLOR": return "{\"t\":\"fixbytes\",\"n\":3}";
            case "network.codec.ByteBufCodecs.GAME_PROFILE_PROPERTIES": return "{\"t\":\"profile_props\"}";
            case "network.codec.ByteBufCodecs.PLAYER_NAME": return "{\"t\":\"string\"}";
            case "core.UUIDUtil.STREAM_CODEC": return "{\"t\":\"uuid\"}";
            case "resources.ResourceLocation.STREAM_CODEC":
            case "resources.Identifier.STREAM_CODEC": return "{\"t\":\"string\"}";
            case "world.phys.Vec3.STREAM_CODEC": return "{\"t\":\"fixlist\",\"n\":3,\"c\":{\"t\":\"double\"}}";
            case "core.BlockPos.STREAM_CODEC": return "{\"t\":\"long\"}";
            case "core.Direction.STREAM_CODEC": return "{\"t\":\"varint\"}";
            case "network.chat.ComponentSerialization.STREAM_CODEC":
            case "network.chat.ComponentSerialization.TRUSTED_STREAM_CODEC":
            case "network.chat.ComponentSerialization.TRUSTED_CONTEXT_FREE_STREAM_CODEC": return "{\"t\":\"text\"}";
            case "network.chat.ComponentSerialization.OPTIONAL_STREAM_CODEC":
            case "network.chat.ComponentSerialization.TRUSTED_OPTIONAL_STREAM_CODEC": return "{\"t\":\"opt\",\"c\":{\"t\":\"text\"}}";
            case "world.item.ItemStack.OPTIONAL_STREAM_CODEC": return "{\"t\":\"item\"}";
            case "world.item.ItemStack.STREAM_CODEC": return "{\"t\":\"item\"}";
            case "world.item.ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC": return "{\"t\":\"item_delimited\"}";
            case "world.item.ItemStack.OPTIONAL_LIST_STREAM_CODEC": return "{\"t\":\"list\",\"c\":{\"t\":\"item\"}}";
            case "core.component.DataComponentPatch.STREAM_CODEC": return "{\"t\":\"patch\"}";
            case "core.component.DataComponentPatch.DELIMITED_STREAM_CODEC": return "{\"t\":\"patch_delimited\"}";
            case "core.component.TypedDataComponent.STREAM_CODEC": return "{\"t\":\"typed_component\"}";
            default: return null;
        }
    }

    static String enclosing(Class<?> c) {
        Method m = c.getEnclosingMethod();
        if (m != null) return m.getDeclaringClass().getSimpleName() + "." + m.getName();
        Class<?> e = c.getEnclosingClass();
        return e == null ? "" : e.getSimpleName() + ".<init>";
    }

    static String shape(Object codec) throws Exception {
        Class<?> c = codec.getClass();
        String enc = enclosing(c);
        switch (enc) {
            case "StreamCodec.map": case "StreamCodec.mapStream": case "StreamCodec.cast":
                return walk(cap(codec, "this$0"));
            case "StreamCodec.unit":
                return "{\"t\":\"unit\"}";
            case "StreamCodec.composite": {
                StringBuilder b = new StringBuilder("{\"t\":\"struct\",\"f\":[");
                for (int i = 1; ; i++) {
                    Object f;
                    try { f = cap(codec, "codec" + i); } catch (NoSuchFieldException e) { break; }
                    if (i > 1) b.append(',');
                    b.append(walk(f));
                }
                return b.append("]}").toString();
            }
            case "StreamCodec.dispatch": {
                Object key = cap(codec, "this$0");
                Object fn = cap(codec, "codec");
                return dispatch(key, (Function<Object, Object>) fn);
            }
            case "StreamCodec.recursive": {
                Object sup = cap(codec, "inner");
                Object inner = ((Supplier<?>) sup).get();
                return walk(inner);
            }
            case "ByteBufCodecs.optional":
                return "{\"t\":\"opt\",\"c\":" + walk(cap(codec, "original")) + "}";
            case "ByteBufCodecs.collection":
                return "{\"t\":\"list\",\"c\":" + walk(cap(codec, "elementCodec")) + "}";
            case "ByteBufCodecs.fixedSizeCollection":
                return "{\"t\":\"fixlist\",\"n\":" + cap(codec, "size") + ",\"c\":" + walk(cap(codec, "elementCodec")) + "}";
            case "ByteBufCodecs.map":
                return "{\"t\":\"map\",\"k\":" + walk(cap(codec, "keyCodec")) + ",\"v\":" + walk(cap(codec, "valueCodec")) + "}";
            case "ByteBufCodecs.either":
                return "{\"t\":\"either\",\"l\":" + walk(cap(codec, "leftCodec")) + ",\"r\":" + walk(cap(codec, "rightCodec")) + "}";
            case "ByteBufCodecs.lengthPrefixed":
                return "{\"t\":\"lenpre\",\"c\":" + walk(cap(codec, "original")) + "}";
            case "ByteBufCodecs.idMapper":
                return "{\"t\":\"varint\"}";
            case "ByteBufCodecs.stringUtf8":
                return "{\"t\":\"string\"}";
            case "ByteBufCodecs.byteArray":
                return "{\"t\":\"bytes\"}";
            case "ByteBufCodecs.fixedBitSet":
                return "{\"t\":\"fixbytes\",\"n\":" + ((Integer) cap(codec, "size") + 7) / 8 + "}";
            case "ByteBufCodecs.tagCodec": case "ByteBufCodecs.compoundTagCodec": case "ByteBufCodecs.optionalTagCodec":
            case "ByteBufCodecs.fromCodec": case "ByteBufCodecs.fromCodecWithRegistries":
            case "ByteBufCodecs.fromCodecTrusted": case "ByteBufCodecs.fromCodecWithRegistriesTrusted":
                return "{\"t\":\"nbt\"}";
            case "ByteBufCodecs.lenientJson":
                return "{\"t\":\"string\"}";
            case "ByteBufCodecs.registry":
                return "{\"t\":\"reg\",\"r\":" + q(regName(cap(codec, "registryKey"))) + "}";
            case "ByteBufCodecs.holder":
                return "{\"t\":\"holder\",\"r\":" + q(regName(cap(codec, "registryKey"))) + ",\"c\":" + walk(cap(codec, "directCodec")) + "}";
            case "ByteBufCodecs.holderSet":
                return "{\"t\":\"holderset\",\"r\":" + q(regName(cap(codec, "registryKey"))) + "}";
            case "Bounds.createStreamCodec":
                return "{\"t\":\"bounds\",\"c\":" + walk(cap(codec, "numberCodec")) + "}";
            case "ByteBufCodecs.writeCollection": case "ByteBufCodecs.<init>":
                break;
        }
        // Lambdas built by StreamCodec.of / ofMember: hand-written code.
        if ("world.item.trading.MerchantOffer.STREAM_CODEC".equals(STATICS.get(codec))) {
            Object cost = staticGet("net.minecraft.world.item.trading.ItemCost", "STREAM_CODEC");
            Object optCost = staticGet("net.minecraft.world.item.trading.ItemCost", "OPTIONAL_STREAM_CODEC");
            return "{\"t\":\"struct\",\"f\":[" + walk(cost) + ",{\"t\":\"item\"}," + walk(optCost)
                + ",{\"t\":\"bool\"},{\"t\":\"int\"},{\"t\":\"int\"},{\"t\":\"int\"},{\"t\":\"int\"},{\"t\":\"float\"},{\"t\":\"int\"}]}";
        }
        String host = c.isHidden() || c.getName().contains("$$Lambda") ? c.getName().replaceAll("\\$\\$Lambda.*", "") : c.getName();
        String name = STATICS.get(codec);
        String where = enc.isEmpty() ? simple(c) : enc;
        if (enc.equals("StreamCodec.of") || enc.equals("StreamCodec.ofMember")) {
            Object dec = cap(codec, "decoder");
            where = enc + " " + lambdaHost(dec);
        }
        String msg = "custom codec " + (name != null ? name : "?") + " @ " + where;
        PROBLEMS.add(msg);
        return "{\"t\":\"custom\",\"at\":" + q(where) + "}";
    }

    static String lambdaHost(Object lambda) {
        String n = lambda.getClass().getName();
        int i = n.indexOf("$$Lambda");
        return i > 0 ? n.substring(14 < i && n.startsWith("net.minecraft.") ? 14 : 0, i) : n;
    }

    /** dispatch(type, codecFn): enumerate the key space through the key codec.
     *  Cases are listed in key order: registry id order, enum id order, or for
     *  an either key all left keys then all right keys. */
    static String dispatch(Object keyCodec, Function<Object, Object> fn) throws Exception {
        String keyShape = walk(keyCodec);
        List<Function<Object, Object>> maps = new ArrayList<>();
        Object k = keyCodec;
        for (int guard = 0; guard < 8; guard++) {
            String enc = enclosing(k.getClass());
            if (enc.equals("StreamCodec.map")) { maps.add((Function<Object, Object>) cap(k, "to")); k = cap(k, "this$0"); continue; }
            if (enc.equals("StreamCodec.mapStream") || enc.equals("StreamCodec.cast")) { k = cap(k, "this$0"); continue; }
            break;
        }
        List<Object> keys = new ArrayList<>();
        List<String> names = new ArrayList<>();
        String enc = enclosing(k.getClass());
        if (enc.equals("ByteBufCodecs.either")) {
            Class<?> either = Class.forName("com.mojang.datafixers.util.Either");
            Method left = either.getMethod("left", Object.class), right = either.getMethod("right", Object.class);
            List<Object> lk = new ArrayList<>(), rk = new ArrayList<>();
            List<String> ln = new ArrayList<>(), rn = new ArrayList<>();
            keySpace(cap(k, "leftCodec"), lk, ln);
            keySpace(cap(k, "rightCodec"), rk, rn);
            for (int i = 0; i < lk.size(); i++) { keys.add(left.invoke(null, lk.get(i))); names.add("L:" + ln.get(i)); }
            for (int i = 0; i < rk.size(); i++) { keys.add(right.invoke(null, rk.get(i))); names.add("R:" + rn.get(i)); }
        } else {
            keySpace(k, keys, names);
        }
        StringBuilder b = new StringBuilder("{\"t\":\"dispatch\",\"k\":" + keyShape + ",\"cases\":[");
        for (int i = 0; i < keys.size(); i++) {
            if (i > 0) b.append(',');
            Object key = keys.get(i);
            Object sub;
            try {
                for (int m = maps.size() - 1; m >= 0; m--) key = maps.get(m).apply(key);
                sub = fn.apply(key);
            } catch (Throwable t) { sub = null; }
            b.append("[").append(q(names.get(i))).append(',').append(sub == null ? "null" : walk(sub)).append(']');
        }
        return b.append("]}").toString();
    }

    static void keySpace(Object k, List<Object> keys, List<String> names) throws Exception {
        for (int guard = 0; guard < 8; guard++) {
            String enc = enclosing(k.getClass());
            if (enc.equals("StreamCodec.map") || enc.equals("StreamCodec.mapStream") || enc.equals("StreamCodec.cast")) {
                if (enc.equals("StreamCodec.map")) throw new IllegalStateException("mapped key inside either");
                k = cap(k, "this$0"); continue;
            }
            if (enc.equals("ByteBufCodecs.registry")) {
                Object reg = registryByKey(cap(k, "registryKey"));
                for (Object e : (Iterable<?>) reg) {
                    keys.add(e);
                    names.add(String.valueOf(call(reg, "getKey", e)));
                }
                return;
            }
            if (enc.equals("ByteBufCodecs.idMapper")) {
                IntFunction<?> byId = (IntFunction<?>) cap(k, "byId");
                for (int i = 0; i < 4096; i++) {
                    Object v;
                    try { v = byId.apply(i); } catch (Throwable t) { break; }
                    if (v == null || keys.contains(v)) break;
                    keys.add(v);
                    names.add(nameOf(v));
                }
                return;
            }
            throw new IllegalStateException("dispatch key " + enc);
        }
    }

    static String nameOf(Object v) {
        try { return String.valueOf(call(v, "getSerializedName")); } catch (Throwable t) { }
        return String.valueOf(v);
    }

    static Object call(Object o, String m, Object arg) throws Exception {
        for (Method x : o.getClass().getMethods())
            if (x.getName().equals(m) && x.getParameterCount() == 1) { x.setAccessible(true); return x.invoke(o, arg); }
        throw new NoSuchMethodException(m);
    }

    static Object BUILTIN;
    static Object registryByKey(Object rk) throws Exception {
        Object root = staticGet("net.minecraft.core.registries.BuiltInRegistries", "REGISTRY");
        Object loc;
        try { loc = call(rk, "location"); } catch (NoSuchMethodException e) { loc = call(rk, "identifier"); }
        for (Method x : root.getClass().getMethods()) {
            if ((x.getName().equals("getValue") || x.getName().equals("get")) && x.getParameterCount() == 1
                && x.getParameterTypes()[0].getSimpleName().matches("ResourceLocation|Identifier")) {
                Object r = x.invoke(root, loc);
                if (r instanceof Optional<?> o) r = o.orElse(null);
                if (r != null) return r;
            }
        }
        throw new IllegalStateException("no static registry " + loc + " (dispatch over a datapack registry)");
    }

    // ---------------------------------------------------------------- main

    public static void main(String[] a) throws Exception {
        Class.forName("net.minecraft.SharedConstants").getMethod("tryDetectVersion").invoke(null);
        Class.forName("net.minecraft.server.Bootstrap").getMethod("bootStrap").invoke(null);
        STREAM_CODEC = Class.forName("net.minecraft.network.codec.StreamCodec");
        // 26.x binds item components only once registries are loaded (what
        // the data generator's components report does).
        try {
            Object init = staticGet("net.minecraft.core.registries.BuiltInRegistries", "DATA_COMPONENT_INITIALIZERS");
            Object lookup = vanillaLookup();
            Method build = null;
            for (Method m : init.getClass().getMethods()) if (m.getName().equals("build")) build = m;
            for (Object pending : (List<?>) build.invoke(init, lookup)) call(pending, "apply");
        } catch (NoSuchFieldException e) { }

        // Every class of the server jar (the jar that holds SharedConstants).
        String jar = Class.forName("net.minecraft.SharedConstants").getProtectionDomain().getCodeSource().getLocation().getPath();
        List<String> classes = new ArrayList<>();
        try (var z = new java.util.zip.ZipFile(jar)) {
            for (var e : Collections.list(z.entries())) {
                String n = e.getName();
                if (n.startsWith("net/minecraft/") && n.endsWith(".class") && !n.contains("/data/") && !n.contains("gametest"))
                    classes.add(n.substring(0, n.length() - 6).replace('/', '.'));
            }
        }
        indexStatics(classes);

        StringBuilder out = new StringBuilder("{\n");
        // Data component types, by network id.
        Object compReg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "DATA_COMPONENT_TYPE");
        out.append("\"components\": [\n");
        int i = 0;
        for (Object t : (Iterable<?>) compReg) {
            String name = String.valueOf(call(compReg, "getKey", t));
            Object sc = call(t, "streamCodec");
            String s;
            try { s = sc == null ? "null" : walk(sc); }
            catch (Throwable e) { s = "null"; PROBLEMS.add("component " + name + ": " + e); }
            out.append(i++ > 0 ? ",\n" : "").append(" [").append(q(name)).append(", ").append(s).append("]");
        }
        out.append("\n],\n");

        // Particle options, by particle type id.
        Object partReg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "PARTICLE_TYPE");
        out.append("\"particles\": [\n");
        i = 0;
        for (Object t : (Iterable<?>) partReg) {
            String name = String.valueOf(call(partReg, "getKey", t));
            String s;
            try { s = walk(call(t, "streamCodec")); }
            catch (Throwable e) { s = "null"; PROBLEMS.add("particle " + name + ": " + e); }
            out.append(i++ > 0 ? ",\n" : "").append(" [").append(q(name)).append(", ").append(s).append("]");
        }
        out.append("\n],\n");

        // Other named codecs mc-protocol reads.
        String[][] extra = {
            {"slot_display", "net.minecraft.world.item.crafting.display.SlotDisplay", "STREAM_CODEC"},
            {"recipe_display", "net.minecraft.world.item.crafting.display.RecipeDisplay", "STREAM_CODEC"},
            {"recipe_display_entry", "net.minecraft.world.item.crafting.display.RecipeDisplayEntry", "STREAM_CODEC"},
            {"merchant_offers", "net.minecraft.world.item.trading.MerchantOffers", "STREAM_CODEC"},
            {"resolvable_profile", "net.minecraft.world.item.component.ResolvableProfile", "STREAM_CODEC"},
            {"painting_variant", "net.minecraft.world.entity.decoration.PaintingVariant", "STREAM_CODEC"},
            {"painting_variant", "net.minecraft.world.entity.decoration.painting.PaintingVariant", "STREAM_CODEC"},
            {"wolf_variant", "net.minecraft.world.entity.animal.WolfVariant", "STREAM_CODEC"},
            {"particle", "net.minecraft.core.particles.ParticleTypes", "STREAM_CODEC"},
            {"recipe_property_set", "net.minecraft.world.item.crafting.RecipePropertySet", "STREAM_CODEC"},
            {"select_recipes", "net.minecraft.world.item.crafting.SelectableRecipe$SingleInputSet", "noRecipeCodec"},
            {"hashed_stack", "net.minecraft.network.HashedStack", "STREAM_CODEC"},
        };
        out.append("\"codecs\": {\n");
        i = 0;
        for (String[] e : extra) {
            Object c;
            try { c = staticGet(e[1], e[2]); } catch (Throwable t) { continue; }
            String s;
            try { s = walk(c); } catch (Throwable t) { s = "null"; PROBLEMS.add(e[0] + ": " + t); }
            out.append(i++ > 0 ? ",\n" : "").append(" ").append(q(e[0])).append(": ").append(s);
        }
        out.append("\n},\n");

        // Definitions of named codecs.
        out.append("\"defs\": {\n");
        i = 0;
        for (var e : DEFS.entrySet()) {
            out.append(i++ > 0 ? ",\n" : "").append(" ").append(q(e.getKey())).append(": ").append(e.getValue());
        }
        out.append("\n},\n");

        // Items.
        Object itemReg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "ITEM");
        Object maxStack = staticGet("net.minecraft.core.component.DataComponents", "MAX_STACK_SIZE");
        Object maxDamage = staticGet("net.minecraft.core.component.DataComponents", "MAX_DAMAGE");
        out.append("\"items\": [\n");
        i = 0;
        List<Object> items = new ArrayList<>();
        Fuel fuel = new Fuel();
        for (Object it : (Iterable<?>) itemReg) {
            items.add(it);
            Object comps = call(it, "components");
            Object ms = call(comps, "get", maxStack), md = call(comps, "get", maxDamage);
            String name = String.valueOf(call(itemReg, "getKey", it));
            Object stack = newStack(it);
            out.append(i++ > 0 ? ",\n" : "").append(" [").append(q(name.substring(10))).append(", ")
               .append(ms == null ? 64 : ms).append(", ").append(md == null ? 0 : md)
               .append(", ").append(q(equipSlot(stack))).append(", ").append(fuel.ticks(it, stack))
               .append(", ").append(q(remainder(itemReg, it))).append(", ").append(call(it, "canFitInsideContainerItems"))
               .append(", ").append(menuFlags(name, stack))
               .append("]");
        }
        out.append("\n],\n");
        out.append("\"problems\": [\n");
        for (int p = 0; p < PROBLEMS.size(); p++) out.append(p > 0 ? ",\n" : "").append(" ").append(q(PROBLEMS.get(p)));
        out.append("\n]\n}\n");
        Files.writeString(Path.of(a[0]), out);
        System.out.println("components " + ((Collection<?>) toList(compReg)).size() + ", defs " + DEFS.size() + ", problems " + PROBLEMS.size());
        for (String p : PROBLEMS) System.out.println("  " + p);

        if (a.length > 1) Golden.write(Path.of(a[1]), items, compReg);
    }

    static Object BREWING;
    static Object BREWING_FUEL_COMPONENT;

    /**
     * What menu slots accept the item: 1 brewing ingredient, 2 brewing fuel,
     * 4 beacon payment, 8 brewing bottle slot. From 26.3 brewing is
     * recipe-driven: ingredients (and more bottle inputs) come from the
     * brewing_reagent / brewing_input recipe property sets at runtime.
     */
    static int menuFlags(String name, Object stack) throws Exception {
        if (BREWING == null) {
            Object flags = staticGet("net.minecraft.world.flag.FeatureFlags", "DEFAULT_FLAGS");
            try {
                Class<?> pb = Class.forName("net.minecraft.world.item.alchemy.PotionBrewing");
                for (Method m : pb.getMethods())
                    if (m.getName().equals("bootstrap") && m.getParameterCount() == 1) BREWING = m.invoke(null, flags);
            } catch (ClassNotFoundException e) { BREWING = "recipes"; }
            try { BREWING_FUEL_COMPONENT = staticGet("net.minecraft.core.component.DataComponents", "BREWING_FUEL"); }
            catch (Exception e) { }
        }
        Map<String, Set<String>> tags = ItemTags.load();
        int f = 0;
        if (!(BREWING instanceof String)) for (Method m : BREWING.getClass().getMethods())
            if (m.getName().equals("isIngredient") && m.getParameterCount() == 1 && (Boolean) m.invoke(BREWING, stack)) f |= 1;
        boolean fuel;
        if (BREWING_FUEL_COMPONENT != null) fuel = call(stack, "get", BREWING_FUEL_COMPONENT) != null;
        else if (tags.containsKey("minecraft:brewing_fuel")) fuel = tags.get("minecraft:brewing_fuel").contains(name);
        else fuel = name.equals("minecraft:blaze_powder");
        if (fuel) f |= 2;
        if (tags.getOrDefault("minecraft:beacon_payment_items", Set.of()).contains(name)) f |= 4;
        if (tags.containsKey("minecraft:brewing_potion_inputs") ? tags.get("minecraft:brewing_potion_inputs").contains(name)
            : List.of("minecraft:potion", "minecraft:splash_potion", "minecraft:lingering_potion", "minecraft:glass_bottle").contains(name)) f |= 8;
        return f;
    }

    static Object newStack(Object item) throws Exception {
        Class<?> st = Class.forName("net.minecraft.world.item.ItemStack");
        for (Constructor<?> c : st.getConstructors())
            if (c.getParameterCount() == 1 && c.getParameterTypes()[0].getSimpleName().equals("ItemLike")) return c.newInstance(item);
        throw new NoSuchMethodException("ItemStack(ItemLike)");
    }

    /** Equipment slot a player wears this item in ("" = main hand). */
    static String equipSlot(Object stack) throws Exception {
        Object slot = null;
        try {
            Object eqType = staticGet("net.minecraft.core.component.DataComponents", "EQUIPPABLE");
            Object eq = call(stack, "get", eqType);
            if (eq != null) slot = call(eq, "slot");
        } catch (NoSuchFieldException e) {
            Class<?> eqb = Class.forName("net.minecraft.world.item.Equipable");
            Object eq = eqb.getMethod("get", stack.getClass()).invoke(null, stack);
            if (eq != null) slot = call(eq, "getEquipmentSlot");
        }
        if (slot == null) return "";
        String n = String.valueOf(call(slot, "getSerializedName"));
        return n.equals("mainhand") ? "" : n;
    }

    /** Item left in the crafting grid when this one is used ("" = none). */
    static String remainder(Object itemReg, Object item) throws Exception {
        Object r;
        try { r = call(item, "getCraftingRemainder"); }
        catch (NoSuchMethodException e) { r = call(item, "getCraftingRemainingItem"); }
        Class<?> itemCls = Class.forName("net.minecraft.world.item.Item");
        for (int guard = 0; guard < 4 && r != null && !itemCls.isInstance(r); guard++) {
            if (r instanceof Optional<?> o) { r = o.orElse(null); continue; }
            if (r.getClass().getSimpleName().equals("ItemStack") && (Boolean) call(r, "isEmpty")) return "";
            Object next = null;
            for (String m : new String[]{"getItem", "item", "value"}) {
                try { next = call(r, m); break; } catch (NoSuchMethodException e) { }
            }
            r = next;
        }
        if (r == null) return "";
        String n = String.valueOf(call(itemReg, "getKey", r));
        return n.equals("minecraft:air") ? "" : n.substring(10);
    }

    /** Furnace burn time in ticks (0 = not a fuel). */
    static class Fuel {
        Map<?, ?> legacy;
        Object values;
        Object component;
        Fuel() throws Exception {
            try {
                Method getFuel = Class.forName("net.minecraft.world.level.block.entity.AbstractFurnaceBlockEntity").getMethod("getFuel");
                ItemTags.bindLegacy();
                legacy = (Map<?, ?>) getFuel.invoke(null);
                return;
            } catch (NoSuchMethodException e) { }
            try {
                Class<?> fv = Class.forName("net.minecraft.world.level.block.entity.FuelValues");
                Object flags = staticGet("net.minecraft.world.flag.FeatureFlags", "DEFAULT_FLAGS");
                Object lookup = ItemTags.lookupWithTags(vanillaLookup());
                for (Method m : fv.getMethods())
                    if (m.getName().equals("vanillaBurnTimes") && m.getParameterCount() == 2) values = m.invoke(null, lookup, flags);
                return;
            } catch (ClassNotFoundException e) { }
            component = staticGet("net.minecraft.core.component.DataComponents", "COOKING_FUEL");
        }
        int ticks(Object item, Object stack) throws Exception {
            if (legacy != null) { Object t = legacy.get(item); return t == null ? 0 : (Integer) t; }
            if (values != null) return (Integer) call(values, "burnDuration", stack);
            Object c = call(stack, "get", component);
            if (c == null) return 0;
            for (Method m : c.getClass().getMethods())
                if (m.getParameterCount() == 0 && (m.getReturnType() == int.class) && !m.getName().equals("hashCode")) return (Integer) m.invoke(c);
            return 1;
        }
    }

    /**
     * Item tags read from the jar's built-in data pack. Built-in registries
     * have no tags bound outside a running server, so FuelValues (which
     * reads tags) gets a lookup that answers tag queries from these, and the
     * item holders get their tags bound (for Holder.is(tag)).
     */
    static class ItemTags {
        static Map<String, Set<String>> TAGS;

        static Map<String, Set<String>> load() throws Exception {
            if (TAGS != null) return TAGS;
            Map<String, List<String>> raw = new HashMap<>();
            Class<?> fv = Class.forName("net.minecraft.world.item.Item");
            Path jar = Paths.get(fv.getProtectionDomain().getCodeSource().getLocation().toURI());
            try (java.util.zip.ZipFile z = new java.util.zip.ZipFile(jar.toFile())) {
                for (java.util.zip.ZipEntry e : Collections.list(z.entries())) {
                    String n = e.getName();
                    String pre = n.startsWith("data/minecraft/tags/item/") ? "data/minecraft/tags/item/"
                        : n.startsWith("data/minecraft/tags/items/") ? "data/minecraft/tags/items/" : null;
                    if (pre == null || !n.endsWith(".json")) continue;
                    String body = new String(z.getInputStream(e).readAllBytes(), "UTF-8");
                    // {"values": ["a", "#b", {"id": "c", "required": false}]}
                    List<String> vals = new ArrayList<>();
                    java.util.regex.Matcher mt = java.util.regex.Pattern.compile("\"([^\"]*)\"")
                        .matcher(body.substring(body.indexOf("\"values\"") + 8));
                    while (mt.find()) {
                        String v = mt.group(1);
                        if (!v.equals("id") && !v.equals("required")) vals.add(v);
                    }
                    raw.put("minecraft:" + n.substring(pre.length(), n.length() - 5), vals);
                }
            }
            if (raw.isEmpty()) throw new IllegalStateException("no item tags in " + jar);
            TAGS = new HashMap<>();
            for (String t : raw.keySet()) TAGS.put(t, resolve(raw, t, new HashSet<>()));
            return TAGS;
        }

        static Set<String> resolve(Map<String, List<String>> raw, String tag, Set<String> seen) {
            Set<String> out = new LinkedHashSet<>();
            if (!seen.add(tag)) return out;
            for (String v : raw.getOrDefault(tag, List.of())) {
                if (v.startsWith("#")) out.addAll(resolve(raw, v.substring(1), seen));
                else out.add(v.contains(":") ? v : "minecraft:" + v);
            }
            return out;
        }

        static Object itemByName(String name) throws Exception {
            Object reg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "ITEM");
            Object id = parseId(name);
            for (String m : new String[]{"getValue", "get"})
                for (Method x : reg.getClass().getMethods())
                    if (x.getName().equals(m) && x.getParameterCount() == 1 && x.getParameterTypes()[0].isInstance(id))
                        return x.invoke(reg, id);
            throw new IllegalStateException("no item lookup");
        }

        static Object parseId(String name) throws Exception {
            for (String c : new String[]{"net.minecraft.resources.Identifier", "net.minecraft.resources.ResourceLocation"}) {
                try { return Class.forName(c).getMethod("parse", String.class).invoke(null, name); }
                catch (ClassNotFoundException e) { }
            }
            throw new IllegalStateException("no identifier class");
        }

        /** 1.21.1: bind the item registry's tags (Registry.bindTags). */
        static void bindLegacy() throws Exception {
            Map<String, Set<String>> tags = load();
            Class<?> tagKey = Class.forName("net.minecraft.tags.TagKey");
            Object itemRegKey = staticGet("net.minecraft.core.registries.Registries", "ITEM");
            Method create = tagKey.getMethod("create", itemRegKey.getClass(), parseId("minecraft:x").getClass());
            Map<Object, List<Object>> map = new HashMap<>();
            for (Map.Entry<String, Set<String>> e : tags.entrySet()) {
                List<Object> hs = new ArrayList<>();
                for (String i : e.getValue()) hs.add(holder(itemByName(i)));
                map.put(create.invoke(null, itemRegKey, parseId(e.getKey())), hs);
            }
            Object reg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "ITEM");
            for (Method m : reg.getClass().getMethods())
                if (m.getName().equals("bindTags") && m.getParameterCount() == 1 && m.getParameterTypes()[0] == Map.class) {
                    m.invoke(reg, map);
                    return;
                }
            throw new IllegalStateException("no Registry.bindTags(Map)");
        }

        static Object holder(Object item) throws Exception { return call(item, "builtInRegistryHolder"); }

        static Object lookupWithTags(Object provider) throws Exception {
            Map<String, Set<String>> tags = load();
            // Bind every item holder's tags.
            Map<Object, List<Object>> byHolder = new HashMap<>();
            Class<?> tagKey = Class.forName("net.minecraft.tags.TagKey");
            Object itemRegKey = staticGet("net.minecraft.core.registries.Registries", "ITEM");
            Method create = tagKey.getMethod("create", itemRegKey.getClass(), parseId("minecraft:x").getClass());
            Map<String, Object> keys = new HashMap<>();
            for (String t : tags.keySet()) keys.put(t, create.invoke(null, itemRegKey, parseId(t)));
            Object reg = staticGet("net.minecraft.core.registries.BuiltInRegistries", "ITEM");
            for (Object item : (Iterable<?>) reg) byHolder.put(holder(item), new ArrayList<>());
            for (Map.Entry<String, Set<String>> e : tags.entrySet())
                for (String i : e.getValue()) {
                    List<Object> l = byHolder.get(holder(itemByName(i)));
                    if (l != null) l.add(keys.get(e.getKey()));
                }
            Method bind = null;
            for (Class<?> c = holder(itemByName("minecraft:stone")).getClass(); c != null && bind == null; c = c.getSuperclass())
                for (Method m : c.getDeclaredMethods()) if (m.getName().equals("bindTags")) bind = m;
            bind.setAccessible(true);
            for (Map.Entry<Object, List<Object>> e : byHolder.entrySet()) bind.invoke(e.getKey(), e.getValue());

            Class<?> holderSet = Class.forName("net.minecraft.core.HolderSet");
            Constructor<?> named = Class.forName("net.minecraft.core.HolderSet$Named").getDeclaredConstructors()[0];
            Method bindSet = null;
            for (Method m : Class.forName("net.minecraft.core.HolderSet$Named").getDeclaredMethods()) if (m.getName().equals("bind")) bindSet = m;
            named.setAccessible(true);
            bindSet.setAccessible(true);
            final Method fBind = bindSet;
            Class<?> provIf = Class.forName("net.minecraft.core.HolderLookup$Provider");
            Class<?> lookIf = Class.forName("net.minecraft.core.HolderLookup$RegistryLookup");
            return Proxy.newProxyInstance(provIf.getClassLoader(), new Class<?>[]{provIf}, (pp, pm, pa) -> {
                Object r = invoke(pm, provider, pa);
                if (!pm.getName().equals("lookupOrThrow") || r == null || !pa[0].equals(itemRegKey)) return r;
                Object inner = r;
                return Proxy.newProxyInstance(lookIf.getClassLoader(), new Class<?>[]{lookIf}, (lp, lm, la) -> {
                    if (la != null && la.length == 1 && tagKey.isInstance(la[0]) && (lm.getName().equals("get") || lm.getName().equals("getOrThrow"))) {
                        String loc = String.valueOf(call(la[0], "location"));
                        Set<String> members = tags.get(loc);
                        if (members == null) return lm.getName().equals("get") ? Optional.empty() : null;
                        List<Object> hs = new ArrayList<>();
                        for (String i : members) hs.add(holder(itemByName(i)));
                        Object set = named.newInstance(inner, la[0]);
                        fBind.invoke(set, hs);
                        return lm.getName().equals("get") ? Optional.of(set) : set;
                    }
                    return invoke(lm, inner, la);
                });
            });
        }

        static Object invoke(Method m, Object target, Object[] args) throws Throwable {
            if (m.isDefault() && !m.getDeclaringClass().isInstance(target)) throw new IllegalStateException(m.toString());
            try { m.setAccessible(true); return m.invoke(target, args); }
            catch (InvocationTargetException e) { throw e.getCause(); }
        }
    }

    static Object LOOKUP;
    /** The vanilla datapack registries, built from code (VanillaRegistries). */
    static Object vanillaLookup() throws Exception {
        if (LOOKUP != null) return LOOKUP;
        Class<?> vr = Class.forName("net.minecraft.data.registries.VanillaRegistries");
        for (String n : new String[]{"createWorldLookup", "createLookup"}) {
            try { return LOOKUP = vr.getMethod(n).invoke(null); } catch (NoSuchMethodException e) { }
        }
        throw new NoSuchMethodException("VanillaRegistries lookup");
    }

    static List<Object> toList(Object it) {
        List<Object> l = new ArrayList<>();
        for (Object o : (Iterable<?>) it) l.add(o);
        return l;
    }
}

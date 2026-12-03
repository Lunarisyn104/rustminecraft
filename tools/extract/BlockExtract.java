// Dumps per-block-state physics data (collision + outline shapes, flags,
// fluids, block hardness/friction/...) by loading Mojang's own server classes
// and asking them, like the data generator does for other reports.
//
//   java -cp <server jar + libraries>:<classes> rustmc.BlockExtract out.json [server.txt]
//
// Pass Mojang's server mappings (server.txt, ProGuard format) for obfuscated
// jars (1.21.x). 26.x jars are unobfuscated and need none. Only reflection is
// used, so one compiled class works for every version.
package rustmc;

import java.io.*;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;

public class BlockExtract {
    static final Map<String, String> CLS = new HashMap<>(), CLS_REV = new HashMap<>();
    static final Map<String, Map<String, String>> FIELDS = new HashMap<>(), METHODS = new HashMap<>();
    static boolean mapped;

    static void loadMappings(Path p) throws IOException {
        String cur = null;
        for (String line : Files.readAllLines(p, StandardCharsets.UTF_8)) {
            if (line.startsWith("#") || line.isBlank()) continue;
            int arrow = line.lastIndexOf(" -> ");
            String left = line.substring(0, arrow), obf = line.substring(arrow + 4);
            if (!line.startsWith(" ")) {
                cur = left;
                obf = obf.substring(0, obf.length() - 1);
                CLS.put(cur, obf);
                CLS_REV.put(obf, cur);
                continue;
            }
            String sig = left.trim().replaceFirst("^\\d+:\\d+:", "").replaceFirst("(:\\d+)+$", "");
            String rest = sig.substring(sig.indexOf(' ') + 1);
            int paren = rest.indexOf('(');
            if (paren >= 0) {
                String key = rest.substring(0, rest.indexOf(')') + 1);
                METHODS.computeIfAbsent(cur, k -> new HashMap<>()).put(key, obf);
            } else {
                FIELDS.computeIfAbsent(cur, k -> new HashMap<>()).put(rest, obf);
            }
        }
    }

    static Class<?> cls(String name) throws Exception {
        return Class.forName(mapped ? CLS.get(name) : name);
    }

    static String deobf(Class<?> c) {
        return mapped ? CLS_REV.get(c.getName()) : c.getName();
    }

    static Object staticField(String cls, String name) throws Exception {
        Class<?> c = cls(cls);
        String n = mapped ? FIELDS.get(cls).get(name) : name;
        Field f = c.getDeclaredField(n);
        f.setAccessible(true);
        return f.get(null);
    }

    static double dfield(Object o, String cls, String name) throws Exception {
        String n = mapped ? FIELDS.get(cls).get(name) : name;
        Field f = cls(cls).getDeclaredField(n);
        f.setAccessible(true);
        return f.getDouble(o);
    }

    static final Map<String, Method> CACHE = new HashMap<>();

    /** Find `name(args)` (deobfuscated signature) on c, its superclasses or interfaces. */
    static Method method(Class<?> c, String sig) {
        String ck = c.getName() + "#" + sig;
        Method m = CACHE.get(ck);
        if (m != null) return m;
        String name = sig.substring(0, sig.indexOf('('));
        String args = sig.substring(sig.indexOf('(') + 1, sig.length() - 1);
        String[] argv = args.isEmpty() ? new String[0] : args.split(",");
        String[] want = new String[argv.length];
        for (int i = 0; i < argv.length; i++) {
            want[i] = mapped && CLS.containsKey(argv[i]) ? CLS.get(argv[i]) : argv[i];
        }
        Deque<Class<?>> todo = new ArrayDeque<>(List.of(c));
        while (!todo.isEmpty()) {
            Class<?> k = todo.pop();
            String d = deobf(k);
            String obf = !mapped ? name : (d == null || !METHODS.containsKey(d) ? null : METHODS.get(d).get(sig));
            if (obf != null) {
                for (Method cand : k.getDeclaredMethods()) {
                    if (cand.getName().equals(obf) && !cand.isBridge() && sameParams(cand, want)) {
                        cand.setAccessible(true);
                        CACHE.put(ck, cand);
                        return cand;
                    }
                }
            }
            if (k.getSuperclass() != null) todo.add(k.getSuperclass());
            todo.addAll(List.of(k.getInterfaces()));
        }
        throw new RuntimeException("method not found: " + c.getName() + " " + sig);
    }

    static boolean sameParams(Method m, String[] want) {
        Class<?>[] p = m.getParameterTypes();
        if (p.length != want.length) return false;
        for (int i = 0; i < p.length; i++) {
            if (!p[i].getTypeName().equals(want[i])) return false;
        }
        return true;
    }

    static Object call(Object o, String sig, Object... args) throws Exception {
        return method(o.getClass(), sig).invoke(o, args);
    }

    static Object callStatic(String cls, String sig) throws Exception {
        return method(cls(cls), sig).invoke(null);
    }

    static final String BG = "net.minecraft.world.level.BlockGetter", BP = "net.minecraft.core.BlockPos";
    static final String AABB = "net.minecraft.world.phys.AABB";

    static final Map<String, Integer> SHAPE_IDS = new LinkedHashMap<>();

    static int shape(Object voxelShape) throws Exception {
        List<?> boxes = (List<?>) call(voxelShape, "toAabbs()");
        StringBuilder sb = new StringBuilder("[");
        for (Object b : boxes) {
            if (sb.length() > 1) sb.append(',');
            sb.append('[');
            String[] f = {"minX", "minY", "minZ", "maxX", "maxY", "maxZ"};
            for (int i = 0; i < 6; i++) {
                if (i > 0) sb.append(',');
                sb.append(num(dfield(b, AABB, f[i])));
            }
            sb.append(']');
        }
        String key = sb.append(']').toString();
        return SHAPE_IDS.computeIfAbsent(key, k -> SHAPE_IDS.size());
    }

    static String num(double d) {
        if (d == Math.rint(d) && Math.abs(d) < 1e9) return Long.toString((long) d);
        return Double.toString(d);
    }

    static String num(float f) {
        if (f == Math.rint(f) && Math.abs(f) < 1e9) return Long.toString((long) f);
        return Float.toString(f);
    }

    public static void main(String[] a) throws Exception {
        if (a.length > 1) {
            loadMappings(Path.of(a[1]));
            mapped = true;
        }
        callStatic("net.minecraft.SharedConstants", "tryDetectVersion()");
        callStatic("net.minecraft.server.Bootstrap", "bootStrap()");

        Object idMapper = staticField("net.minecraft.world.level.block.Block", "BLOCK_STATE_REGISTRY");
        int size = (int) call(idMapper, "size()");
        Object getter = staticField("net.minecraft.world.level.EmptyBlockGetter", "INSTANCE");
        Object zero = staticField(BP, "ZERO");
        String F = "net.minecraft.world.level.material.Fluids";
        Object water = staticField(F, "WATER"), flowingWater = staticField(F, "FLOWING_WATER");
        Object lava = staticField(F, "LAVA"), flowingLava = staticField(F, "FLOWING_LAVA");

        Object beReg = staticField("net.minecraft.core.registries.BuiltInRegistries", "BLOCK_ENTITY_TYPE");
        int beCount = (int) call(beReg, "size()");
        List<Object> beTypes = new ArrayList<>();
        for (int i = 0; i < beCount; i++) beTypes.add(call(beReg, "byId(int)", i));
        String BS = "net.minecraft.world.level.block.state.BlockState";
        Map<Object, Integer> blockIds = new IdentityHashMap<>();
        StringBuilder blocks = new StringBuilder(), states = new StringBuilder();
        for (int id = 0; id < size; id++) {
            Object st = call(idMapper, "byId(int)", id);
            Object block = call(st, "getBlock()");
            Integer bi = blockIds.get(block);
            if (bi == null) {
                bi = blockIds.size();
                blockIds.put(block, bi);
                if (bi > 0) blocks.append(",\n");
                blocks.append('[')
                    .append(num((float) call(block, "getFriction()"))).append(',')
                    .append(num((float) call(block, "getSpeedFactor()"))).append(',')
                    .append(num((float) call(block, "getJumpFactor()"))).append(',')
                    .append(num((float) call(block, "getExplosionResistance()"))).append(',');
                // Block entity type id (vanilla creates one client-side when
                // such a block is placed), -1 for none.
                int be = -1;
                for (int i = 0; i < beCount && be < 0; i++) {
                    if ((boolean) call(beTypes.get(i), "isValid(" + BS + ")", st)) be = i;
                }
                blocks.append(be).append(']');
            }
            int coll = shape(call(st, "getCollisionShape(" + BG + "," + BP + ")", getter, zero));
            int outline = shape(call(st, "getShape(" + BG + "," + BP + ")", getter, zero));
            float hardness = (float) call(st, "getDestroySpeed(" + BG + "," + BP + ")", getter, zero);
            int flags = 0;
            if ((boolean) call(st, "isAir()")) flags |= 1;
            if ((boolean) call(st, "requiresCorrectToolForDrops()")) flags |= 2;
            if ((boolean) call(st, "canBeReplaced()")) flags |= 4;
            Object fs = call(st, "getFluidState()");
            Object ft = call(fs, "getType()");
            int fluid = 0;
            if (ft == water || ft == flowingWater) fluid = 1;
            else if (ft == lava || ft == flowingLava) fluid = 2;
            int amount = fluid == 0 ? 0 : (int) call(fs, "getAmount()");
            if (fluid != 0 && (boolean) call(fs, "isSource()")) flags |= 16;
            if (id > 0) states.append(",\n");
            states.append('[').append(bi).append(',').append(coll).append(',').append(outline).append(',')
                .append(num(hardness)).append(',').append(flags).append(',').append(fluid).append(',')
                .append(amount).append(']');
        }
        try (Writer w = Files.newBufferedWriter(Path.of(a[0]))) {
            w.write("{\"blocks\":[\n" + blocks + "],\n\"states\":[\n" + states + "],\n\"shapes\":[\n");
            w.write(String.join(",\n", SHAPE_IDS.keySet()));
            w.write("]}\n");
        }
        System.out.println("states " + size + " blocks " + blockIds.size() + " shapes " + SHAPE_IDS.size());
        System.exit(0);
    }
}

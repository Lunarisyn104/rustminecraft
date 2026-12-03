// Dumps per-version entity data by loading Mojang's own server classes:
//   * entity types in registry order: name, Java class, size (EntityDimensions),
//     category, tracking range, fire immunity
//   * every synced-data field (EntityDataAccessor) of every entity class:
//     its index and serializer, so set_entity_data can be interpreted
//   * the entity data serializer ids (the order set_entity_data uses)
//   * pose ids and equipment slot order
//
//   java -cp <server jar + libraries>:<classes> rustmc.EntityExtract out.json [server.txt]
//
// Pass Mojang's server mappings for obfuscated jars (1.21.x), like
// BlockExtract (whose mapping helpers this reuses).
package rustmc;

import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

import static rustmc.BlockExtract.*;

public class EntityExtract {
    static final Map<String, Map<String, String>> FIELDS_REV = new HashMap<>();

    static String fieldName(Class<?> c, Field f) {
        if (!mapped) return f.getName();
        Map<String, String> m = FIELDS_REV.get(deobf(c));
        String n = m == null ? null : m.get(f.getName());
        return n == null ? f.getName() : n;
    }

    static String simple(Class<?> c) {
        String n = deobf(c);
        if (n == null) n = c.getName();
        return n.substring(n.lastIndexOf('.') + 1).replace('$', '.');
    }

    static String q(String s) {
        return "\"" + s.replace("\\", "\\\\").replace("\"", "\\\"") + "\"";
    }

    static Object get(Field f) throws Exception {
        f.setAccessible(true);
        return f.get(null);
    }

    public static void main(String[] a) throws Exception {
        if (a.length > 1) {
            loadMappings(Path.of(a[1]));
            mapped = true;
            for (var e : FIELDS.entrySet()) {
                Map<String, String> rev = new HashMap<>();
                for (var f : e.getValue().entrySet()) rev.put(f.getValue(), f.getKey());
                FIELDS_REV.put(e.getKey(), rev);
            }
        }
        callStatic("net.minecraft.SharedConstants", "tryDetectVersion()");
        callStatic("net.minecraft.server.Bootstrap", "bootStrap()");

        // Serializers, by network id.
        Class<?> sers = cls("net.minecraft.network.syncher.EntityDataSerializers");
        Map<Object, String> serName = new IdentityHashMap<>();
        for (Field f : sers.getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers()) && cls("net.minecraft.network.syncher.EntityDataSerializer").isAssignableFrom(f.getType())) {
                serName.put(get(f), fieldName(sers, f));
            }
        }
        List<String> serializers = new ArrayList<>();
        Method getSer = method(sers, "getSerializer(int)");
        for (int i = 0; ; i++) {
            Object s = getSer.invoke(null, i);
            if (s == null) break;
            serializers.add(serName.getOrDefault(s, "?"));
        }

        // Entity types (registry order) and their classes, via the generic
        // type argument of the EntityType.X constants.
        Class<?> etCls = cls("net.minecraft.world.entity.EntityType");
        Map<Object, Class<?>> typeClass = new IdentityHashMap<>();
        List<Field> constants = new ArrayList<>(List.of(etCls.getDeclaredFields()));
        try {
            // 26.3 moved the constants to EntityTypes.
            constants.addAll(List.of(cls("net.minecraft.world.entity.EntityTypes").getDeclaredFields()));
        } catch (ClassNotFoundException | NullPointerException e) {
        }
        for (Field f : constants) {
            if (!Modifier.isStatic(f.getModifiers()) || f.getType() != etCls) continue;
            if (f.getGenericType() instanceof ParameterizedType pt && pt.getActualTypeArguments()[0] instanceof Class<?> c) {
                typeClass.put(get(f), c);
            }
        }
        Object reg = staticField("net.minecraft.core.registries.BuiltInRegistries", "ENTITY_TYPE");
        int n = (int) call(reg, "size()");
        Set<Class<?>> classes = new LinkedHashSet<>();
        Class<?> entityBase = cls("net.minecraft.world.entity.Entity");
        StringBuilder types = new StringBuilder();
        for (int id = 0; id < n; id++) {
            Object t = call(reg, "byId(int)", id);
            Object key = call(reg, "getKey(java.lang.Object)", t);
            Class<?> c = typeClass.get(t);
            if (c == null) throw new RuntimeException("no class for entity type " + key);
            for (Class<?> k = c; k != null && entityBase.isAssignableFrom(k); k = k.getSuperclass()) classes.add(k);
            Object dims = call(t, "getDimensions()");
            Object cat = call(t, "getCategory()");
            if (id > 0) types.append(",\n");
            types.append('[').append(q(key.toString())).append(',').append(q(simple(c))).append(',')
                .append(num((float) call(dims, "width()"))).append(',')
                .append(num((float) call(dims, "height()"))).append(',')
                .append(num((float) call(dims, "eyeHeight()"))).append(',')
                .append(q((String) call(cat, "getName()"))).append(',')
                .append((int) call(t, "clientTrackingRange()")).append(',')
                .append((boolean) call(t, "fireImmune()") ? 1 : 0).append(']');
        }

        // Synced data fields per class (static EntityDataAccessor constants).
        Class<?> accCls = cls("net.minecraft.network.syncher.EntityDataAccessor");
        StringBuilder cl = new StringBuilder();
        for (Class<?> c : classes) {
            Class.forName(c.getName(), true, c.getClassLoader());
            List<String> fields = new ArrayList<>();
            for (Field f : c.getDeclaredFields()) {
                if (!Modifier.isStatic(f.getModifiers()) || f.getType() != accCls) continue;
                Object acc = get(f);
                int idx = (int) call(acc, "id()");
                String ser = serName.getOrDefault(call(acc, "serializer()"), "?");
                fields.add("[" + q(fieldName(c, f)) + "," + idx + "," + q(ser) + "]");
            }
            fields.sort(Comparator.comparingInt(s -> Integer.parseInt(s.split(",")[1])));
            Class<?> p = c.getSuperclass();
            if (cl.length() > 0) cl.append(",\n");
            cl.append(q(simple(c))).append(":{\"parent\":")
                .append(entityBase.isAssignableFrom(p) ? q(simple(p)) : "null")
                .append(",\"fields\":[").append(String.join(",", fields)).append("]}");
        }

        // Poses (network id -> name) and equipment slots (wire order).
        StringBuilder poses = new StringBuilder();
        for (Object p : cls("net.minecraft.world.entity.Pose").getEnumConstants()) {
            if (poses.length() > 0) poses.append(',');
            int id = (int) call(p, "id()");
            poses.append('[').append(id).append(',').append(q(((Enum<?>) p).name().toLowerCase())).append(']');
        }
        StringBuilder slots = new StringBuilder();
        for (Object s : cls("net.minecraft.world.entity.EquipmentSlot").getEnumConstants()) {
            if (slots.length() > 0) slots.append(',');
            slots.append(q((String) call(s, "getName()")));
        }

        try (Writer w = Files.newBufferedWriter(Path.of(a[0]))) {
            w.write("{\"serializers\":[");
            for (int i = 0; i < serializers.size(); i++) w.write((i > 0 ? "," : "") + q(serializers.get(i)));
            w.write("],\n\"poses\":[" + poses + "],\n\"equipment_slots\":[" + slots + "],\n");
            w.write("\"types\":[\n" + types + "],\n\"classes\":{\n" + cl + "}}\n");
        }
        System.out.println("entity types " + n + " classes " + classes.size() + " serializers " + serializers.size());
        System.exit(0);
    }
}

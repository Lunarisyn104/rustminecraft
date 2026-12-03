import jdk.internal.org.objectweb.asm.*;
import jdk.internal.org.objectweb.asm.commons.*;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.*;

/** Remap an obfuscated Mojang jar with its ProGuard mappings: Remap in.jar server.txt out.jar [prefix...] */
public class Remap {
    static Map<String,String> cls = new HashMap<>();          // obf -> deobf (internal names)
    static Map<String,String> clsRev = new HashMap<>();       // deobf -> obf
    static Map<String,Map<String,String>> methods = new HashMap<>(); // obf owner -> (obfName+obfDesc -> deobf)
    static Map<String,Map<String,String>> fields = new HashMap<>();  // obf owner -> (obfName -> deobf)
    static Map<String,String[]> supers = new HashMap<>();

    static String desc(String t) {
        int dims = 0;
        while (t.endsWith("[]")) { dims++; t = t.substring(0, t.length() - 2); }
        String d = switch (t) {
            case "int" -> "I"; case "long" -> "J"; case "short" -> "S"; case "byte" -> "B";
            case "char" -> "C"; case "boolean" -> "Z"; case "float" -> "F"; case "double" -> "D"; case "void" -> "V";
            default -> { String in = t.replace('.', '/'); yield "L" + clsRev.getOrDefault(in, in) + ";"; }
        };
        return "[".repeat(dims) + d;
    }

    public static void main(String[] a) throws Exception {
        List<String> lines = Files.readAllLines(Path.of(a[1]));
        for (String l : lines) {
            if (l.startsWith("#") || l.isBlank() || l.startsWith(" ")) continue;
            String[] p = l.substring(0, l.length() - 1).split(" -> ");
            cls.put(p[1].replace('.', '/'), p[0].replace('.', '/'));
            clsRev.put(p[0].replace('.', '/'), p[1].replace('.', '/'));
        }
        String cur = null;
        for (String l : lines) {
            if (l.startsWith("#") || l.isBlank()) continue;
            if (!l.startsWith(" ")) { cur = clsRev.get(l.substring(0, l.indexOf(" -> ")).replace('.', '/')); continue; }
            String[] p = l.trim().split(" -> ");
            String sig = p[0].replaceFirst("^\\d+:\\d+:", "").replaceFirst("(:\\d+)+$", "");
            String type = sig.substring(0, sig.indexOf(' ')), rest = sig.substring(sig.indexOf(' ') + 1);
            int paren = rest.indexOf('(');
            if (paren >= 0) {
                String name = rest.substring(0, paren), args = rest.substring(paren + 1, rest.indexOf(')'));
                StringBuilder d = new StringBuilder("(");
                if (!args.isEmpty()) for (String t : args.split(",")) d.append(desc(t));
                d.append(')').append(desc(type));
                methods.computeIfAbsent(cur, k -> new HashMap<>()).put(p[1] + d, name);
            } else {
                fields.computeIfAbsent(cur, k -> new HashMap<>()).put(p[1], rest);
            }
        }
        Map<String, byte[]> entries = new LinkedHashMap<>();
        try (ZipInputStream z = new ZipInputStream(new FileInputStream(a[0]))) {
            for (ZipEntry e; (e = z.getNextEntry()) != null; ) entries.put(e.getName(), z.readAllBytes());
        }
        for (var e : entries.entrySet()) {
            if (!e.getKey().endsWith(".class")) continue;
            ClassReader r = new ClassReader(e.getValue());
            String[] s = new String[1 + r.getInterfaces().length];
            s[0] = r.getSuperName();
            System.arraycopy(r.getInterfaces(), 0, s, 1, r.getInterfaces().length);
            supers.put(r.getClassName(), s);
        }
        Remapper m = new Remapper() {
            @Override public String map(String internalName) { return cls.getOrDefault(internalName, internalName); }
            String find(String owner, java.util.function.Function<String,String> f) {
                Deque<String> todo = new ArrayDeque<>(List.of(owner));
                Set<String> seen = new HashSet<>();
                while (!todo.isEmpty()) {
                    String o = todo.pop();
                    if (o == null || !seen.add(o)) continue;
                    String r = f.apply(o);
                    if (r != null) return r;
                    String[] s = supers.get(o);
                    if (s != null) todo.addAll(Arrays.asList(s).stream().filter(Objects::nonNull).toList());
                }
                return null;
            }
            @Override public String mapMethodName(String owner, String name, String descriptor) {
                if (name.startsWith("<")) return name;
                String r = find(owner, o -> methods.getOrDefault(o, Map.of()).get(name + descriptor));
                return r != null ? r : name;
            }
            @Override public String mapFieldName(String owner, String name, String descriptor) {
                String r = find(owner, o -> fields.getOrDefault(o, Map.of()).get(name));
                return r != null ? r : name;
            }
            @Override public String mapRecordComponentName(String owner, String name, String descriptor) {
                return mapFieldName(owner, name, descriptor);
            }
        };
        List<String> prefixes = Arrays.asList(a).subList(3, a.length);
        try (ZipOutputStream out = new ZipOutputStream(new FileOutputStream(a[2]))) {
            for (var e : entries.entrySet()) {
                if (!e.getKey().endsWith(".class")) {
                    if (e.getKey().endsWith("/") || e.getKey().startsWith("META-INF/")) continue;
                    if (prefixes.isEmpty()) { out.putNextEntry(new ZipEntry(e.getKey())); out.write(e.getValue()); }
                    continue;
                }
                ClassReader r = new ClassReader(e.getValue());
                String name = m.map(r.getClassName());
                if (!prefixes.isEmpty() && prefixes.stream().noneMatch(name::startsWith)) continue;
                ClassWriter w = new ClassWriter(0);
                r.accept(new ClassRemapper(w, m), 0);
                out.putNextEntry(new ZipEntry(name + ".class"));
                out.write(w.toByteArray());
            }
        }
    }
}

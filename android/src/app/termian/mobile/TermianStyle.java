package app.termian.mobile;

import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

final class TermianStyle {
    private static final int[] DARK = {0xff171a2c,0xff141728,0xff202337,0xff193b39,0xff292d44,
        0xfff0f2f7,0xffadb2c5,0xff52d5a5,0xff164438,0xffffa69f};
    private static final int[] LIGHT = {0xfff8f9fc,0xffecf0f1,0xffffffff,0xffc4e1fa,0xffdfe6eb,
        0xff151929,0xff586373,0xff135c94,0xffd4ede8,0xffa52535};
    static int BAR, BG, SIDEBAR, SURFACE, ACTIVE, INPUT, TEXT, MUTED, GREEN, ON_ACCENT, GREEN_TEXT,
        CONNECTING, CONNECTING_TEXT, ERROR;
    static int TILE;
    static boolean light, compact;
    private static ColorStateList FEEDBACK;

    private static int[] previous=DARK, current=DARK;

    static int defaultColor(int index) {
        return (light?LIGHT:DARK)[index];
    }

    static boolean configure(boolean useLight, boolean dense,MobileAppearance appearance) {
        light=useLight;
        compact=dense;
        previous=current;
        int[] p=appearance.palette(light ? LIGHT : DARK);
        current=p;
        BAR=SIDEBAR=p[0]; BG=p[1]; SURFACE=p[2]; ACTIVE=p[3]; TILE=INPUT=p[4]; TEXT=p[5]; MUTED=p[6];
        GREEN=GREEN_TEXT=CONNECTING_TEXT=p[7]; CONNECTING=p[8]; ERROR=p[9]; ON_ACCENT=BAR | 0xff000000;
        FEEDBACK=ColorStateList.valueOf(light ? 0x16000000 : 0x0dffffff);
        return !java.util.Arrays.equals(previous,current);
    }

    private static int recolor(int color) {
        for(int i=0;i<previous.length;i++) if(previous[i]==color) return current[i];
        return color;
    }

    static void refresh(View view) {
        if(view==null) return;
        android.graphics.drawable.Drawable background=view.getBackground();
        if(background instanceof RippleDrawable) {
            RippleDrawable ripple=(RippleDrawable)background;
            ripple.setColor(FEEDBACK);
            background=ripple.getDrawable(0);
        }
        if(background instanceof android.graphics.drawable.ColorDrawable) {
            android.graphics.drawable.ColorDrawable color=(android.graphics.drawable.ColorDrawable)background;
            color.setColor(recolor(color.getColor()));
        } else if(background instanceof GradientDrawable) {
            GradientDrawable shape=(GradientDrawable)background;
            if(shape.getColor()!=null) shape.setColor(recolor(shape.getColor().getDefaultColor()));
        }
        if(view instanceof TextView) {
            TextView text=(TextView)view;
            text.setTextColor(recolor(text.getCurrentTextColor()));
            text.setHintTextColor(recolor(text.getCurrentHintTextColor()));
        } else if(view instanceof ImageView) {
            ImageView image=(ImageView)view;
            if(image.getTag() instanceof Integer) {
                int color=recolor((Integer)image.getTag());
                image.setColorFilter(color);
                image.setTag(color);
            }
        } else if(view instanceof android.view.ViewGroup) {
            android.view.ViewGroup group=(android.view.ViewGroup)view;
            for(int i=0;i<group.getChildCount();i++) refresh(group.getChildAt(i));
        }
    }

    private android.graphics.Bitmap flags;

    String hostIcon(org.json.JSONObject host) {
        switch(host.optString("icon")) {
            case "servers": case "linux": case "ubuntu": case "debian": case "terminal":
            case "code": case "brand": case "tunnel": return host.optString("icon");
        }
        switch(host.optString("protocol")) {
            case "RDP": return "rdp";
            case "VNC": return "vnc";
        }
        switch(MainActivity.fieldValue(host,"os")) {
            case "ubuntu": return "ubuntu";
            case "debian": return "debian";
            case "": return "servers";
            default: return "linux";
        }
    }

    ImageView flag(int index) {
        if(flags==null) {
            int id=context.getResources().getIdentifier("flags","drawable",context.getPackageName());
            flags=android.graphics.BitmapFactory.decodeResource(context.getResources(),id);
        }
        ImageView image=new ImageView(context);
        image.setImageBitmap(android.graphics.Bitmap.createBitmap(flags,index%16*48,index/16*36,48,36));
        image.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return image;
    }
    private final MainActivity context;
    final Typeface medium, bold;

    TermianStyle(MainActivity context) {
        this.context = context;
        medium=Typeface.createFromAsset(context.getAssets(),"fonts/Manrope-650.ttf");
        bold=Typeface.createFromAsset(context.getAssets(),"fonts/Manrope-800.ttf");
    }

    TextView text(CharSequence content, float sp, int color, int weight) {
        TextView text = new TextView(context);
        text.setText(content);
        text.setTextSize(sp);
        text.setTextColor(color);
        text.setTypeface(weight >= 700 ? bold : medium);
        text.setIncludeFontPadding(false);
        return text;
    }

    GradientDrawable shape(int color, float radius) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(color);
        drawable.setCornerRadius(context.dp(radius));
        return drawable;
    }

    void action(View view, int color) {
        action(view,color,12);
    }

    void action(View view, int color, int radius) {
        if (view instanceof TextView && color==GREEN) ((TextView)view).setTextColor(ON_ACCENT);
        view.setBackground(new RippleDrawable(FEEDBACK, shape(color, radius), shape(0xffffffff, radius)));
        view.setFocusable(true);
    }

    ImageView icon(String name, int color) {
        ImageView icon = new ImageView(context);
        int id = context.getResources().getIdentifier("term_" + name, "drawable", context.getPackageName());
        if (id != 0) icon.setImageResource(id);
        icon.setColorFilter(color);
        if(color!=0xffffffff) icon.setTag(color);
        icon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return icon;
    }

    View iconAction(String name, String label, Runnable click) {
        return iconAction(name,label,MUTED,48,20,click);
    }

    View iconAction(String name, String label, int color, int touchSize, int iconSize, Runnable click) {
        LinearLayout container = new LinearLayout(context);
        container.setGravity(Gravity.CENTER);
        container.setMinimumWidth(context.dp(touchSize));
        container.setMinimumHeight(context.dp(touchSize));
        container.setContentDescription(label);
        container.addView(icon(name,color), new LinearLayout.LayoutParams(context.dp(iconSize), context.dp(iconSize)));
        container.setOnClickListener(v -> click.run());
        action(container, 0);
        return container;
    }

    View destination(String name, String title, boolean selected, Runnable click) {
        LinearLayout column=context.column();
        column.setGravity(Gravity.CENTER);
        ImageView symbol=icon(name,selected && !light ? GREEN : TEXT);
        symbol.setPadding(0,context.dp(6),0,context.dp(6));
        if(selected) symbol.setBackground(shape(ACTIVE,16));
        column.addView(symbol,new LinearLayout.LayoutParams(context.dp(64),context.dp(32)));
        TextView label=text(title,12,TEXT,selected ? 800 : 500);
        label.setMaxLines(1);
        label.setEllipsize(android.text.TextUtils.TruncateAt.END);
        label.setPadding(0,context.dp(5),0,0);
        label.setGravity(Gravity.CENTER);
        column.addView(label,new LinearLayout.LayoutParams(-1,-2));
        column.setSelected(selected);
        column.setOnClickListener(v -> click.run());
        action(column,0);
        return column;
    }

    int glyphColor(String name) {
        if(light) return GREEN;
        switch(name) {
            case "servers": case "hosts": case "rdp": case "grid": case "list": case "edit": return 0xff7dc0ff;
            case "brand": case "terminal": case "local": case "check": case "upload": return 0xff73d9af;
            case "folder": case "open_folder": case "sftp": case "keychain": case "bookmark_filled": return 0xfff3c36f;
            case "snippets": case "vnc": case "assistant": return 0xffc2a5ff;
            case "port_forwarding": case "logs": case "backspace": return 0xfff79d88;
            case "known_hosts": case "gear": case "vaults": case "cloud_sync": case "sorting": return 0xff72cfdb;
            default: return GREEN;
        }
    }

    LinearLayout tool(String name, String title, int background, Runnable click) {
        LinearLayout row = new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(context.dp(12),0,context.dp(12),0);
        row.setMinimumHeight(context.dp(48));
        row.setContentDescription(title);
        int foreground=background==GREEN ? ON_ACCENT : TEXT;
        row.addView(icon(name,background==GREEN ? foreground : glyphColor(name)),new LinearLayout.LayoutParams(context.dp(16),context.dp(16)));
        TextView label=text(title,12,foreground,500);
        label.setMaxLines(1);
        label.setEllipsize(android.text.TextUtils.TruncateAt.END);
        label.setMaxWidth(context.dp(190));
        label.setPadding(context.dp(8),0,0,0);
        row.addView(label);
        row.setOnClickListener(v -> click.run());
        action(row,background,12);
        return row;
    }

    LinearLayout section(String name, String title, boolean selected, Runnable click) {
        return section(name,title,selected,click,-1);
    }

    LinearLayout section(String name, String title, boolean selected, Runnable click, int count) {
        LinearLayout row=new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(context.dp(12),0,context.dp(12),0);
        row.setMinimumHeight(context.dp(48));
        row.addView(icon(name,TEXT),new LinearLayout.LayoutParams(context.dp(20),context.dp(20)));
        TextView label=text(title,14,TEXT,selected ? 700 : 500);
        label.setSingleLine(true);
        label.setPadding(context.dp(12),0,context.dp(4),0);
        label.setEllipsize(android.text.TextUtils.TruncateAt.END);
        row.addView(label,new LinearLayout.LayoutParams(0,-2,1));
        if(count>=0) row.addView(text(Integer.toString(count),12,MUTED,500));
        row.setSelected(selected);
        row.setOnClickListener(v -> click.run());
        action(row,selected ? INPUT : 0,10);
        return row;
    }

    static int tint(int color, int amount) {
        int r=((color >>> 16) & 255)*(255-amount)/255 + amount;
        int g=((color >>> 8) & 255)*(255-amount)/255 + amount;
        int b=(color & 255)*(255-amount)/255 + amount;
        return 0xff000000 | (r << 16) | (g << 8) | b;
    }

    View card(String icon, int tileColor, String title, String detail, Runnable select, Runnable menu) {
        return card(icon,tileColor,title,detail,select,menu,false);
    }

    View fileRow(org.json.JSONObject entry,boolean selected,Runnable select,Runnable hold) {
        boolean hidden=entry.optBoolean("hidden");
        String icon=entry.optBoolean("link")?"link":entry.optBoolean("folder")?"folder":"file";
        LinearLayout row=new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setMinimumHeight(context.dp(compact?48:54));
        row.setPadding(context.dp(16),context.dp(5),context.dp(16),context.dp(5));
        ImageView symbol=icon(selected?"check":icon,selected?ON_ACCENT:MUTED);
        int padding=context.dp(selected?7:5);
        symbol.setPadding(padding,padding,padding,padding);
        if(selected) symbol.setBackground(shape(GREEN,12));
        row.addView(symbol,new LinearLayout.LayoutParams(context.dp(32),context.dp(32)));
        LinearLayout data=context.column();
        data.setPadding(context.dp(10),0,0,0);
        TextView name=text(entry.optString("name"),14,hidden?MUTED:TEXT,500);
        name.setSingleLine(true);
        name.setEllipsize(android.text.TextUtils.TruncateAt.MIDDLE);
        data.addView(name);
        LinearLayout details=new LinearLayout(context);
        String mode=entry.isNull("mode")?"":entry.optString("mode");
        String size=entry.optBoolean("folder")?MainActivity.text("Folder"):entry.optString("size");
        TextView attributes=text((mode.isEmpty()?"":mode+"   ")+size,11,MUTED,400);
        attributes.setSingleLine(true);
        attributes.setEllipsize(android.text.TextUtils.TruncateAt.END);
        details.addView(attributes,new LinearLayout.LayoutParams(0,-2,1));
        details.addView(text(entry.optString("modified"),11,MUTED,400));
        data.addView(details);
        row.addView(data,new LinearLayout.LayoutParams(0,-2,1));
        if(hidden) row.addView(icon("sftp_eye_off",MUTED),new LinearLayout.LayoutParams(context.dp(16),context.dp(16)));
        row.setSelected(selected);
        row.setOnClickListener(v -> select.run());
        row.setOnLongClickListener(v -> {hold.run();return true;});
        action(row,selected?ACTIVE:0,0);
        return row;
    }

    View card(String icon, int tileColor, String title, String detail, Runnable select, Runnable menu, boolean marked) {
        return card(icon,tileColor,title,detail,select,menu,marked,icon.equals("group"),-1,false);
    }

    LinearLayout connection(org.json.JSONObject host, String icon, String title, String detail, Runnable select, Runnable menu, boolean marked) {
        LinearLayout row=card(icon,tileColor(icon),title,detail,select,menu,marked,host.has("protocol"),host.optInt("flag",-1),compact && host.has("protocol"));
        android.widget.FrameLayout tile=(android.widget.FrameLayout)row.getChildAt(0);
        String image=host.optString("image");
        if(!image.isEmpty() && image.length()<=524288) {
            try {
                byte[] bytes=android.util.Base64.decode(image,android.util.Base64.DEFAULT);
                android.graphics.BitmapFactory.Options bounds=new android.graphics.BitmapFactory.Options();
                bounds.inJustDecodeBounds=true;
                android.graphics.BitmapFactory.decodeByteArray(bytes,0,bytes.length,bounds);
                if(bounds.outWidth>0 && bounds.outWidth<=1024 && bounds.outHeight>0 && bounds.outHeight<=1024) {
                    ImageView custom=new ImageView(context);
                    custom.setImageBitmap(android.graphics.BitmapFactory.decodeByteArray(bytes,0,bytes.length));
                    tile.removeViewAt(0);
                    tile.addView(custom,0,new android.widget.FrameLayout.LayoutParams(-1,-1));
                }
            } catch(IllegalArgumentException ignored) {}
        }
        if(host.optBoolean("connected")) {
            View dot=new View(context);
            GradientDrawable online=shape(0xff20ca68,6);
            online.setStroke(context.dp(1),BG);
            dot.setBackground(online);
            tile.addView(dot,new android.widget.FrameLayout.LayoutParams(context.dp(10),context.dp(10),Gravity.RIGHT|Gravity.BOTTOM));
        }
        if(menu!=null && host.optBoolean("favorite")) {
            row.addView(iconAction("bookmark_filled",MainActivity.text("Favorites"),GREEN,40,18,
                () -> context.updateHosts(context.call("favorite","id",host.optString("id")))),2);
        }
        return row;
    }

    int tileColor(String icon) {
        switch(icon) {
            case "keychain": return 0xff986029;
            case "group": case "open_folder": return 0xff074b78;
            case "identity": case "known_hosts": case "local": case "terminal": return 0xff207869;
            case "ubuntu": return 0xffe95420;
            case "debian": return 0xffd70a53;
            case "vnc": case "snippets": return 0xff6451a5;
            default: return 0xff0c4a79;
        }
    }

    private LinearLayout card(String icon, int tileColor, String title, String detail, Runnable select, Runnable menu, boolean marked, boolean holdOnly, int flag, boolean dense) {
        LinearLayout row = new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(context.dp(dense ? 8 : 12),0,context.dp(12),0);
        row.setMinimumHeight(context.dp(dense ? 52 : 60));
        android.widget.FrameLayout tile = new android.widget.FrameLayout(context);
        if(tileColor==TILE) {
            switch(icon) {
                case "keychain": case "group": case "open_folder": case "identity":
                case "known_hosts": case "local": case "snippets": tileColor=tileColor(icon); break;
            }
        }
        tile.setBackground(shape(tileColor,dense ? 9 : 11));
        tile.setClipToOutline(true);
        tile.addView(icon(icon, tileColor==TILE ? glyphColor(icon) : 0xffffffff),
            new android.widget.FrameLayout.LayoutParams(context.dp(21), context.dp(21), Gravity.CENTER));
        if (flag>=0) {
            tile.addView(flag(flag),new android.widget.FrameLayout.LayoutParams(context.dp(16),context.dp(12),Gravity.LEFT|Gravity.BOTTOM));
        }
        int edge=context.dp(dense ? 32 : 36);
        row.addView(tile, new LinearLayout.LayoutParams(edge,edge));
        LinearLayout titles = context.column();
        titles.setPadding(context.dp(12),context.dp(6),context.dp(2),context.dp(6));
        TextView name = text(title, 14, TEXT, 500);
        name.setMaxLines(1);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        titles.addView(name);
        if (detail != null && !detail.isEmpty()) {
            TextView subtitle = text(detail, 11, MUTED, 400);
            subtitle.setPadding(0,context.dp(2),0,0);
            subtitle.setMaxLines(1);
            subtitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
            titles.addView(subtitle);
        }
        row.addView(titles, new LinearLayout.LayoutParams(0, -2, 1));
        if (menu != null) {
            if(!holdOnly) {
                row.addView(iconAction("dots",MainActivity.text("Actions")+" · "+title,MUTED,40,18,menu),
                    new LinearLayout.LayoutParams(context.dp(40),context.dp(48)));
            }
            row.setOnLongClickListener(v -> { menu.run(); return true; });
        }
        if (select != null) row.setOnClickListener(v -> select.run());
        action(row,marked ? ACTIVE : SURFACE,dense ? 12 : 16);
        return row;
    }
}

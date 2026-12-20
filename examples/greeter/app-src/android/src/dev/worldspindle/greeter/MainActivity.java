package dev.worldspindle.greeter;

import android.Manifest;
import android.app.Activity;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * Test fixture: type a name, press Greet, read the greeting; press Locate to ask for location.
 * Back shows "Back pressed".
 */
public class MainActivity extends Activity {
    private static final String[] LOCATION = {
        Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION
    };
    private TextView greeting;
    private TextView location;

    /** Shows the press instead of closing, so a scenario can observe it. */
    @Override
    public void onBackPressed() {
        greeting.setText("Back pressed");
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(48, 160, 48, 48);
        EditText name = new EditText(this);
        name.setId(R.id.name);
        name.setHint("Name");
        name.setSingleLine(true);
        Button greet = new Button(this);
        greet.setId(R.id.greet);
        greet.setText("Greet");
        greeting = new TextView(this);
        greeting.setId(R.id.greeting);
        greeting.setTextSize(24);
        greet.setOnClickListener(v -> greeting.setText("Hello, " + name.getText()));
        root.addView(name);
        root.addView(greet);
        Button locate = new Button(this);
        locate.setId(R.id.locate);
        locate.setText("Locate");
        location = new TextView(this);
        location.setId(R.id.location);
        location.setText("Location not asked");
        locate.setOnClickListener(v -> {
            if (granted()) {
                location.setText("Location allowed");
            } else {
                requestPermissions(LOCATION, 1);
            }
        });
        root.addView(greeting);
        root.addView(locate);
        root.addView(location);
        for (int i = 1; i <= 40; i++) {
            TextView row = new TextView(this);
            row.setId(getResources().getIdentifier("row-" + i, "id", getPackageName()));
            row.setText("Row " + i);
            row.setMinHeight(Math.round(48 * getResources().getDisplayMetrics().density));
            root.addView(row);
        }
        ScrollView scroll = new ScrollView(this);
        scroll.addView(root);
        setContentView(scroll);
    }

    private boolean granted() {
        return checkSelfPermission(LOCATION[1]) == PackageManager.PERMISSION_GRANTED;
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] names, int[] results) {
        location.setText(granted() ? "Location allowed" : "Location denied");
    }
}
